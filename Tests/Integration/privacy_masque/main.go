package main

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"time"

	masque "github.com/quic-go/masque-go"
	quic "github.com/quic-go/quic-go"
	"github.com/quic-go/quic-go/http3"
	"github.com/yosida95/uritemplate/v3"
)

var local = net.IPv4(127, 0, 0, 1)

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func identity(role, peer string) *tls.Config {
	pair, err := tls.LoadX509KeyPair(filepath.Join(role, role+".crt"), filepath.Join(role, role+".key"))
	check(err)
	pem, err := os.ReadFile(filepath.Join(role, peer+"-ca.crt"))
	check(err)
	pool := x509.NewCertPool()
	if !pool.AppendCertsFromPEM(pem) {
		panic("invalid test issuer")
	}
	config := &tls.Config{Certificates: []tls.Certificate{pair}, MinVersion: tls.VersionTLS13,
		NextProtos: []string{http3.NextProtoH3}, SessionTicketsDisabled: true}
	if role == "server" {
		config.ClientCAs = pool
		config.ClientAuth = tls.RequireAndVerifyClientCert
	} else {
		config.ServerName = "127.0.0.1"
		config.RootCAs = pool
	}
	return config
}

func template(authority string) *uritemplate.Template {
	return uritemplate.MustNew("https://" + authority + "/.well-known/masque/udp/{target_host}/{target_port}/")
}

func serve(datagrams bool) {
	outside, err := net.ListenUDP("udp4", &net.UDPAddr{IP: local})
	check(err)
	defer outside.Close()
	tmpl := template(outside.LocalAddr().String())
	var proxy masque.Proxy
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.TLS == nil || r.TLS.Version != tls.VersionTLS13 || len(r.TLS.VerifiedChains) == 0 || r.TLS.NegotiatedProtocol != "h3" {
			w.WriteHeader(http.StatusForbidden)
			return
		}
		if r.Method == http.MethodConnect && r.Host == "stream.example.org:443" && r.URL.Path == "" {
			w.WriteHeader(http.StatusOK)
			if err := http.NewResponseController(w).Flush(); err != nil {
				return
			}
			var buf [4]byte
			if _, err := io.ReadFull(r.Body, buf[:]); err == nil {
				_, _ = w.Write(append([]byte("tcp:"), buf[:]...))
			}
			return
		}
		req, e := masque.ParseProxyRequest(r, tmpl)
		if e != nil || !datagrams || r.Header.Get(http3.CapsuleProtocolHeader) != "?1" ||
			(req.Target != "voice.example.org:443" && req.Target != "video.example.org:443") {
			w.WriteHeader(http.StatusForbidden)
			return
		}
		echo, e := net.ListenUDP("udp4", &net.UDPAddr{IP: local})
		check(e)
		defer echo.Close()
		conn, e := net.DialUDP("udp4", &net.UDPAddr{IP: local}, echo.LocalAddr().(*net.UDPAddr))
		check(e)
		go func() {
			var b [2048]byte
			for {
				n, remote, err := echo.ReadFromUDP(b[:])
				if err != nil {
					return
				}
				if !remote.IP.Equal(local) {
					return
				}
				if _, err := echo.WriteToUDP(append([]byte(req.Target+"|"), b[:n]...), remote); err != nil {
					return
				}
			}
		}()
		_ = proxy.ProxyConnectedSocket(r.Context(), w, req, conn)
	})
	serverTLS := identity("server", "client")
	if !datagrams {
		serverTLS.VerifyConnection = func(state tls.ConnectionState) error {
			if len(state.VerifiedChains) > 0 && state.NegotiatedProtocol == "h3" {
				fmt.Println("authenticated")
			}
			return nil
		}
	}
	s := http3.Server{TLSConfig: serverTLS, QUICConfig: &quic.Config{EnableDatagrams: datagrams, MaxIdleTimeout: 15 * time.Second}, EnableDatagrams: datagrams, Handler: handler}
	fmt.Println(outside.LocalAddr().(*net.UDPAddr).Port)
	go func() { _ = s.Serve(outside) }()
	_, _ = io.Copy(io.Discard, os.Stdin)
	_ = s.Close()
}

func denied(port string) {
	p, err := strconv.ParseUint(port, 10, 16)
	check(err)
	ctx, cancel := context.WithTimeout(context.Background(), 4*time.Second)
	defer cancel()
	req, err := masque.NewRequest(ctx, template(fmt.Sprintf("127.0.0.1:%d", p)), "127.0.0.1:443")
	check(err)
	tr := masque.Transport{TLSClientConfig: identity("client", "server")}
	conn, r, _ := tr.Dial(req)
	if conn != nil {
		conn.Close()
	}
	if r == nil || r.StatusCode != http.StatusForbidden {
		panic("expected authenticated CONNECT-UDP denial")
	}
	fmt.Println(r.StatusCode)
}

func main() {
	log.SetOutput(io.Discard)
	switch os.Args[1] {
	case "serve":
		serve(true)
	case "no-datagrams":
		serve(false)
	case "denied":
		denied(os.Args[2])
	default:
		panic("unexpected test")
	}
}
