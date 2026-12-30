package main

import (
	"crypto/ed25519"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/binary"
	"encoding/pem"
	"io"
	"math/big"
	"net/netip"
	"sync/atomic"
	"time"

	"golang.zx2c4.com/wireguard/tun/netstack"
)

type dotStats struct {
	accepts, handshakes, questions, clearTCP, originTCP atomic.Uint64
}

func resolverCertificate(mode string) tls.Certificate {
	now := time.Now()
	rootPub, rootKey, err := ed25519.GenerateKey(rand.Reader)
	must(err)
	ca := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "Fixture DNS CA"},
		NotBefore: now.Add(-3 * time.Hour), NotAfter: now.Add(time.Hour),
		KeyUsage: x509.KeyUsageCertSign, BasicConstraintsValid: true, IsCA: true,
	}
	der, err := x509.CreateCertificate(rand.Reader, ca, ca, rootPub, rootKey)
	must(err)
	save("dns-ca.crt", string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der})))
	pub, key, err := ed25519.GenerateKey(rand.Reader)
	must(err)
	leaf := &x509.Certificate{
		SerialNumber: big.NewInt(2), DNSNames: []string{"dns.example.org"},
		NotBefore: now.Add(-2 * time.Hour), NotAfter: now.Add(time.Hour),
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	switch mode {
	case "valid", "mismatch", "truncated":
	case "wrong-name":
		leaf.DNSNames[0] = "other.example.org"
	case "expired":
		leaf.NotAfter = now.Add(-time.Hour)
	default:
		panic("unknown DNS fixture mode")
	}
	der, err = x509.CreateCertificate(rand.Reader, leaf, ca, pub, rootKey)
	must(err)
	return tls.Certificate{Certificate: [][]byte{der}, PrivateKey: key}
}

func (d *dotStats) start(stack *netstack.Net, mode string) {
	clear, err := stack.ListenTCPAddrPort(netip.AddrPortFrom(resolver, 53))
	must(err)
	go func() {
		for {
			c, err := clear.Accept()
			if err != nil {
				return
			}
			d.clearTCP.Add(1)
			c.Close()
		}
	}()
	tlsSocket, err := stack.ListenTCPAddrPort(netip.AddrPortFrom(resolver, 853))
	must(err)
	config := &tls.Config{
		Certificates: []tls.Certificate{resolverCertificate(mode)},
		ClientAuth:   tls.RequestClientCert, MinVersion: tls.VersionTLS13,
	}
	go func() {
		for {
			c, err := tlsSocket.Accept()
			if err != nil {
				return
			}
			d.accepts.Add(1)
			go d.serve(tls.Server(c, config), mode)
		}
	}()
}

func (d *dotStats) serve(c *tls.Conn, mode string) {
	defer c.Close()
	must(c.SetDeadline(time.Now().Add(15 * time.Second)))
	if c.Handshake() != nil {
		return
	}
	state := c.ConnectionState()
	if state.ServerName != "dns.example.org" || state.Version != tls.VersionTLS13 ||
		state.DidResume || len(state.PeerCertificates) != 0 {
		panic("unexpected DNS TLS identity or session")
	}
	d.handshakes.Add(1)
	var length [2]byte
	for {
		if _, err := io.ReadFull(c, length[:]); err != nil {
			return
		}
		query := make([]byte, binary.BigEndian.Uint16(length[:]))
		if _, err := io.ReadFull(c, query); err != nil {
			return
		}
		reply := answer(query, "voice.example.org.", "video.example.org.", "screen.example.org.")
		d.questions.Add(1)
		switch mode {
		case "mismatch":
			reply[0] ^= 1
		case "truncated":
			reply[2] |= 2
		}
		binary.BigEndian.PutUint16(length[:], uint16(len(reply)))
		if _, err := c.Write(append(length[:], reply...)); err != nil {
			return
		}
	}
}
