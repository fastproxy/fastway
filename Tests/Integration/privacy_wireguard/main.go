package main

import (
	"bufio"
	"crypto/ecdh"
	"crypto/rand"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"net"
	"net/netip"
	"os"
	"slices"
	"sync/atomic"

	"golang.org/x/net/dns/dnsmessage"
	"golang.zx2c4.com/wireguard/conn"
	"golang.zx2c4.com/wireguard/device"
	"golang.zx2c4.com/wireguard/tun/netstack"
)

var (
	loop     = netip.MustParseAddr("127.0.0.1")
	resolver = netip.MustParseAddr("192.0.1.53")
	origin   = netip.MustParseAddr("192.0.1.80")
	client   = netip.MustParseAddr("10.207.72.2")
)

type loopBind struct {
	socket *net.UDPConn
	live   atomic.Bool
}

func (b *loopBind) Open(port uint16) ([]conn.ReceiveFunc, uint16, error) {
	actual := b.socket.LocalAddr().(*net.UDPAddr).AddrPort().Port()
	if (port != 0 && port != actual) || !b.live.CompareAndSwap(false, true) {
		return nil, 0, conn.ErrBindAlreadyOpen
	}
	return []conn.ReceiveFunc{b.receive}, actual, nil
}

func (b *loopBind) receive(packets [][]byte, sizes []int, peers []conn.Endpoint) (int, error) {
	for {
		n, source, err := b.socket.ReadFromUDPAddrPort(packets[0])
		if err != nil {
			return 0, err
		}
		if source.Addr() == loop {
			sizes[0] = n
			peers[0] = &conn.StdNetEndpoint{AddrPort: source}
			return 1, nil
		}
	}
}

func (b *loopBind) Send(packets [][]byte, ep conn.Endpoint) error {
	to := ep.(*conn.StdNetEndpoint).AddrPort
	if to.Addr() != loop {
		return errors.New("non-loopback peer")
	}
	for _, p := range packets {
		if _, err := b.socket.WriteToUDPAddrPort(p, to); err != nil {
			return err
		}
	}
	return nil
}

func (b *loopBind) Close() error {
	if b.live.Swap(false) {
		return b.socket.Close()
	}
	return nil
}

func (*loopBind) BatchSize() int       { return 1 }
func (*loopBind) SetMark(uint32) error { return nil }
func (*loopBind) ParseEndpoint(string) (conn.Endpoint, error) {
	return nil, errors.New("configured endpoint forbidden")
}

func answer(query []byte, hosts ...string) []byte {
	var m dnsmessage.Message
	must(m.Unpack(query))
	if m.Response || len(m.Questions) != 1 || m.Questions[0].Type != dnsmessage.TypeA ||
		!slices.Contains(hosts, m.Questions[0].Name.String()) {
		panic("unexpected DNS question")
	}
	m.Response = true
	m.RecursionAvailable = true
	m.Answers = []dnsmessage.Resource{{
		Header: dnsmessage.ResourceHeader{Name: m.Questions[0].Name, Type: dnsmessage.TypeA, Class: dnsmessage.ClassINET, TTL: 60},
		Body:   &dnsmessage.AResource{A: origin.As4()},
	}}
	data, err := m.Pack()
	must(err)
	return data
}

func serveUDP(s net.PacketConn, count *atomic.Uint64, reply func([]byte) []byte) {
	var buf [2048]byte
	for {
		n, remote, err := s.ReadFrom(buf[:])
		if err != nil {
			return
		}
		count.Add(1)
		_, err = s.WriteTo(reply(buf[:n]), remote)
		if err != nil {
			return
		}
	}
}

func serveTCP(s net.Listener, count, accepts *atomic.Uint64) {
	c, err := s.Accept()
	if err != nil {
		return
	}
	defer c.Close()
	accepts.Add(1)
	var msg [4]byte
	for {
		if _, err := io.ReadFull(c, msg[:]); err != nil {
			return
		}
		count.Add(1)
		if _, err := c.Write(append([]byte("tcp:"), msg[:]...)); err != nil {
			return
		}
	}
}

func must(err error) {
	if err != nil {
		panic(err)
	}
}

func save(name, data string) {
	f, err := os.OpenFile(name, os.O_CREATE|os.O_WRONLY|os.O_EXCL, 0600)
	must(err)
	_, err = io.WriteString(f, data)
	must(err)
	must(f.Close())
}

func main() {
	serverKey, err := ecdh.X25519().GenerateKey(rand.Reader)
	must(err)
	clientKey, err := ecdh.X25519().GenerateKey(rand.Reader)
	must(err)
	save("wireguard.key", base64.StdEncoding.EncodeToString(clientKey.Bytes())+"\n")

	socket, err := net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	must(err)
	tun, stack, err := netstack.CreateNetTUN([]netip.Addr{resolver, origin}, nil, 1360)
	must(err)
	dev := device.NewDevice(tun, &loopBind{socket: socket}, device.NewLogger(device.LogLevelSilent, ""))
	defer dev.Close()
	config := fmt.Sprintf("private_key=%x\npublic_key=%x\nallowed_ip=%s/32\n",
		serverKey.Bytes(), clientKey.PublicKey().Bytes(), client)
	if dev.IpcSet(config) != nil {
		panic("WireGuard configuration rejected")
	}
	must(dev.Up())

	var dot dotStats
	upstream := fmt.Sprintf("%q", resolver.String())
	if len(os.Args) > 1 {
		dot.start(stack, os.Args[1])
		upstream = fmt.Sprintf(`{"ip":%q,"tls-name":"dns.example.org","trust":"private"}`, resolver.String())
	}
	save("wireguard.json", fmt.Sprintf(`{"address":%q,"dns":%s,"public-key":%q}`,
		client.String(), upstream, base64.StdEncoding.EncodeToString(serverKey.PublicKey().Bytes())))

	dns, err := stack.ListenUDPAddrPort(netip.AddrPortFrom(resolver, 53))
	must(err)
	udp, err := stack.ListenUDPAddrPort(netip.AddrPortFrom(origin, 443))
	must(err)
	tcp, err := stack.ListenTCPAddrPort(netip.AddrPortFrom(origin, 443))
	must(err)
	var queries, packets, messages atomic.Uint64
	go serveUDP(dns, &queries, func(q []byte) []byte { return answer(q, "voice.example.org.") })
	go serveUDP(udp, &packets, func(p []byte) []byte { return append([]byte("udp:"), p...) })
	go serveTCP(tcp, &messages, &dot.originTCP)

	fmt.Println(socket.LocalAddr().(*net.UDPAddr).Port)
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		if in.Text() == "dot" {
			fmt.Println(dot.accepts.Load(), dot.handshakes.Load(), dot.questions.Load(), dot.clearTCP.Load(), dot.originTCP.Load())
			continue
		}
		fmt.Println(queries.Load(), packets.Load(), messages.Load())
	}
}
