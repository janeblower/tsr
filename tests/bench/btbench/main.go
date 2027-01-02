// btbench is the load side of the stand: data generator,
// BitTorrent seeder with an HTTP tracker, and a verifying HTTP client.
package main

import (
	"bufio"
	"bytes"
	"crypto/aes"
	"crypto/cipher"
	"crypto/sha1"
	"crypto/tls"
	"encoding/binary"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"math/rand/v2"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	"github.com/anacrolix/utp"
)

const announceURL = "http://127.0.0.1:7000/announce"

func main() {
	if len(os.Args) < 2 {
		log.Fatal("usage: btbench gen|seed|get|seek|calib")
	}
	args := os.Args[2:]
	switch os.Args[1] {
	case "gen":
		gen(args)
	case "seed":
		seed(args)
	case "get":
		get(args)
	case "seek":
		seek(args)
	case "calib":
		calib()
	default:
		log.Fatal("unknown command")
	}
}

func must(err error) {
	if err != nil {
		log.Fatal(err)
	}
}

func mmap(path string) []byte {
	f, err := os.Open(path)
	must(err)
	defer f.Close()
	st, err := f.Stat()
	must(err)
	b, err := syscall.Mmap(int(f.Fd()), 0, int(st.Size()), syscall.PROT_READ, syscall.MAP_SHARED)
	must(err)
	return b
}

func gen(args []string) {
	fs := flag.NewFlagSet("gen", flag.ExitOnError)
	out := fs.String("file", "", "data file to create")
	size := fs.Int64("size", 1<<30+100_000, "bytes")
	fs.Parse(args)

	// AES-CTR over zeroes: incompressible and identical on every machine.
	block, err := aes.NewCipher([]byte("btbench-fixedkey"))
	must(err)
	stream := cipher.NewCTR(block, make([]byte, aes.BlockSize))
	f, err := os.Create(*out)
	must(err)
	buf := make([]byte, 1<<20)
	for left := *size; left > 0; left -= int64(len(buf)) {
		clear(buf)
		stream.XORKeyStream(buf, buf)
		buf = buf[:min(int64(len(buf)), left)]
		_, err = f.Write(buf)
		must(err)
	}
	must(f.Close())

	data := mmap(*out)
	name := filepath.Base(*out)
	for _, mib := range []int{1, 4, 16} {
		pl := mib << 20
		var pieces []byte
		for off := 0; off < len(data); off += pl {
			h := sha1.Sum(data[off:min(off+pl, len(data))])
			pieces = append(pieces, h[:]...)
		}
		info := fmt.Sprintf("d6:lengthi%de4:name%d:%s12:piece lengthi%de6:pieces%d:%se",
			len(data), len(name), name, pl, len(pieces), pieces)
		torrent := fmt.Sprintf("d8:announce%d:%s4:info%se", len(announceURL), announceURL, info)
		must(os.WriteFile(fmt.Sprintf("%s.%dm.torrent", *out, mib), []byte(torrent), 0o644))
		fmt.Printf("%d %x\n", mib, sha1.Sum([]byte(info)))
	}
}

type request struct {
	index, begin, length uint32
	due                  time.Time
}

type seeder struct {
	data   []byte
	hashes map[[20]byte]int
	infos  map[[20]byte][]byte // given to peers that ask, if there are any
	rate   float64
	delay  time.Duration
	split  time.Duration
	sent   atomic.Int64
	conns  atomic.Int64

	given, refused, wrong atomic.Int64 // blocks the leeches got, in bytes, and did not get
}

func seed(args []string) {
	fs := flag.NewFlagSet("seed", flag.ExitOnError)
	file := fs.String("file", "", "data file made by gen")
	peers := fs.Int("peers", 8, "number of seeding addresses")
	rate := fs.Float64("rate", 0, "bytes/s per connection, 0 = unlimited")
	delay := fs.Duration("delay", 0, "emulated round trip time")
	split := fs.Duration("split", 0, "send every block in two halves this far apart")
	modes := fs.String("modes", "any", "what the peers take, in turns: any, open, mse, utp, utp-mse; 'any' is TCP with either handshake")
	metadata := fs.Bool("metadata", false, "give the info dictionary, for magnet links")
	liars := fs.Int("liars", 0, "how many of the peers, the last ones, send some blocks wrong")
	leeches := fs.Int("leeches", 0, "number of peers that have nothing and ask for what the server has")
	leechRate := fs.Float64("leech-rate", 0, "bytes/s each of them reads, 0 = unlimited")
	fs.Parse(args)

	s := &seeder{data: mmap(*file), hashes: map[[20]byte]int{}, infos: map[[20]byte][]byte{}, rate: *rate, delay: *delay, split: *split}
	for _, mib := range []int{1, 4, 16} {
		t, err := os.ReadFile(fmt.Sprintf("%s.%dm.torrent", *file, mib))
		must(err)
		i := bytes.Index(t, []byte("4:info")) + 6
		hash := sha1.Sum(t[i : len(t)-1])
		s.hashes[hash] = mib << 20
		if *metadata {
			s.infos[hash] = t[i : len(t)-1]
		}
	}
	var compact []byte
	kinds := strings.Split(*modes, ",")
	for i := 1; i <= *peers; i++ {
		mode := kinds[(i-1)%len(kinds)]
		// The second octet differs so BEP 40 priorities never collide in TorrServer.
		ip := net.IPv4(127, byte(i), 0, 1).To4()
		var ln net.Listener
		var err error
		if strings.HasPrefix(mode, "utp") {
			ln, err = utp.NewSocket("udp4", net.JoinHostPort(ip.String(), "6881"))
		} else {
			ln, err = net.Listen("tcp4", net.JoinHostPort(ip.String(), "6881"))
		}
		must(err)
		compact = append(append(compact, ip...), 6881>>8, 6881&0xff)
		go func() {
			for {
				c, err := ln.Accept()
				must(err)
				go s.serve(c, mode, i > *peers-*liars)
			}
		}()
	}
	for i := 1; i <= *leeches; i++ {
		ip := net.IPv4(127, byte(200+i), 0, 1).To4()
		ln, err := net.Listen("tcp4", net.JoinHostPort(ip.String(), "6881"))
		must(err)
		compact = append(append(compact, ip...), 6881>>8, 6881&0xff)
		go func() {
			for {
				c, err := ln.Accept()
				must(err)
				go s.leech(c, *leechRate)
			}
		}()
	}
	http.HandleFunc("/announce", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprintf(w, "d8:intervali1800e5:peers%d:%se", len(compact), compact)
	})
	http.HandleFunc("/stats", func(w http.ResponseWriter, r *http.Request) {
		fmt.Fprintf(w, `{"sent":%d,"conns":%d,"given":%d,"refused":%d,"wrong":%d}`,
			s.sent.Load(), s.conns.Load(), s.given.Load(), s.refused.Load(), s.wrong.Load())
	})
	must(http.ListenAndServe("127.0.0.1:7000", nil))
}

func (s *seeder) serve(c net.Conn, mode string, lies bool) {
	defer c.Close()
	time.Sleep(s.delay)
	r := bufio.NewReaderSize(c, 64<<10)
	start, err := r.Peek(20)
	if err != nil {
		return
	}
	if string(start) != "\x13BitTorrent protocol" {
		if mode == "open" {
			return
		}
		secret, err := s.acceptMSE(c, r, strings.HasSuffix(mode, "mse"))
		if err != nil {
			return
		}
		c = secret
		r = bufio.NewReaderSize(c, 64<<10)
	} else if strings.HasSuffix(mode, "mse") {
		return
	}
	var hs [68]byte
	if _, err := io.ReadFull(r, hs[:]); err != nil {
		return
	}
	hash := [20]byte(hs[28:48])
	pieceLen, ok := s.hashes[hash]
	if !ok {
		return
	}
	info := s.infos[hash]
	extended := hs[25]&0x10 != 0 && info != nil
	time.Sleep(s.delay)
	clear(hs[20:28])
	copy(hs[48:], fmt.Sprintf("-BB0001-%012d", rand.IntN(1e12)))
	n := (len(s.data) + pieceLen - 1) / pieceLen
	if extended {
		hs[25] |= 0x10
	}
	msg := append([]byte{}, hs[:]...)
	msg = binary.BigEndian.AppendUint32(msg, uint32(1+(n+7)/8))
	msg = append(msg, 5)
	bits := make([]byte, (n+7)/8)
	for i := range n {
		bits[i/8] |= 0x80 >> (i % 8)
	}
	msg = append(msg, bits...)
	if extended {
		msg = appendExtended(msg, 0, fmt.Sprintf("d1:md11:ut_metadatai1ee13:metadata_sizei%de4:reqqi250ee", len(info)), nil)
	}
	if _, err := c.Write(msg); err != nil {
		return
	}
	s.conns.Add(1)
	defer s.conns.Add(-1)

	var mu sync.Mutex
	cond := sync.NewCond(&mu)
	var queue []request
	closed := false
	defer func() { mu.Lock(); closed = true; mu.Unlock(); cond.Signal() }()

	go func() {
		defer c.Close()
		var next time.Time
		for {
			mu.Lock()
			for len(queue) == 0 && !closed {
				cond.Wait()
			}
			if closed {
				mu.Unlock()
				return
			}
			take := min(len(queue), 32)
			if s.rate > 0 || s.delay > 0 || s.split > 0 {
				take = 1
			}
			batch := append([]request{}, queue[:take]...)
			queue = queue[:copy(queue, queue[take:])]
			mu.Unlock()

			var bufs net.Buffers
			total := 0
			for _, q := range batch {
				time.Sleep(time.Until(q.due))
				off := int(q.index)*pieceLen + int(q.begin)
				if off+int(q.length) > len(s.data) {
					return
				}
				h := make([]byte, 0, 13)
				h = binary.BigEndian.AppendUint32(h, 9+q.length)
				h = append(h, 7)
				h = binary.BigEndian.AppendUint32(h, q.index)
				h = binary.BigEndian.AppendUint32(h, q.begin)
				data := s.data[off : off+int(q.length)]
				if lies && rand.IntN(20) == 0 {
					data = bytes.Clone(data)
					data[rand.IntN(len(data))] ^= 1
				}
				bufs = append(bufs, h, data)
				total += int(q.length)
			}
			if s.rate > 0 {
				if now := time.Now(); next.Before(now) {
					next = now
				}
				next = next.Add(time.Duration(float64(total) / s.rate * 1e9))
				time.Sleep(time.Until(next))
			}
			if s.split > 0 {
				half := int(batch[0].length) / 2
				first := net.Buffers{bufs[0], bufs[1][:half]}
				if _, err := first.WriteTo(c); err != nil {
					return
				}
				time.Sleep(s.split)
				bufs = net.Buffers{bufs[1][half:]}
			}
			if _, err := bufs.WriteTo(c); err != nil {
				return
			}
			s.sent.Add(int64(total))
		}
	}()

	var theirs byte // the id the other side takes ut_metadata under
	for {
		var hdr [5]byte
		if _, err := io.ReadFull(r, hdr[:4]); err != nil {
			return
		}
		l := binary.BigEndian.Uint32(hdr[:4])
		if l == 0 {
			continue
		}
		if l > 1<<20 {
			return
		}
		if _, err := io.ReadFull(r, hdr[4:]); err != nil {
			return
		}
		if hdr[4] == 20 {
			body := make([]byte, l-1)
			if _, err := io.ReadFull(r, body); err != nil {
				return
			}
			if err := metadata(c, body, info, &theirs); err != nil {
				return
			}
			continue
		}
		if hdr[4] != 6 && hdr[4] != 8 {
			if _, err := r.Discard(int(l - 1)); err != nil {
				return
			}
			if hdr[4] == 2 {
				if _, err := c.Write([]byte{0, 0, 0, 1, 1}); err != nil {
					return
				}
			}
			continue
		}
		var b [12]byte
		if _, err := io.ReadFull(r, b[:]); err != nil {
			return
		}
		q := request{binary.BigEndian.Uint32(b[:]), binary.BigEndian.Uint32(b[4:]),
			binary.BigEndian.Uint32(b[8:]), time.Now().Add(s.delay)}
		mu.Lock()
		if hdr[4] == 6 {
			queue = append(queue, q)
		} else {
			for i, o := range queue {
				if o.index == q.index && o.begin == q.begin {
					queue = append(queue[:i], queue[i+1:]...)
					break
				}
			}
		}
		mu.Unlock()
		cond.Signal()
	}
}

func appendExtended(msg []byte, id byte, dict string, data []byte) []byte {
	msg = binary.BigEndian.AppendUint32(msg, uint32(2+len(dict)+len(data)))
	return append(append(append(msg, 20, id), dict...), data...)
}

// metadata reads an extended message and answers a request for a part of the info dictionary.
func metadata(c net.Conn, body, info []byte, theirs *byte) error {
	number := func(key string) int {
		_, rest, _ := bytes.Cut(body, []byte(key+"i"))
		digits, _, _ := bytes.Cut(rest, []byte("e"))
		n, _ := strconv.Atoi(string(digits))
		return n
	}
	if body[0] == 0 {
		*theirs = byte(number("11:ut_metadata"))
		return nil
	}
	piece := number("5:piece")
	if *theirs == 0 || number("8:msg_type") != 0 || piece < 0 || piece*(16<<10) >= len(info) {
		return nil
	}
	part := info[piece*(16<<10):]
	part = part[:min(len(part), 16<<10)]
	dict := fmt.Sprintf("d8:msg_typei1e5:piecei%de10:total_sizei%dee", piece, len(info))
	_, err := c.Write(appendExtended(nil, *theirs, dict, part))
	return err
}

type result struct {
	Offset   int64   `json:"offset"`
	Bytes    int64   `json:"bytes"`
	OK       bool    `json:"ok"`
	Err      string  `json:"err,omitempty"`
	TTFB     float64 `json:"ttfb_ms"`
	T1M      float64 `json:"t1mib_ms"`
	Secs     float64 `json:"secs"`
	Late     float64 `json:"late_ms"`
	NumStall int     `json:"stalls"`
}

// fetch reads [off, off+n) over a fresh connection and compares every byte with the source.
func fetch(url string, src []byte, off, n int64, rate float64) (res result) {
	res.Offset = off
	start := time.Now()
	ms := func() float64 { return float64(time.Since(start).Microseconds()) / 1000 }
	defer func() { res.Secs = time.Since(start).Seconds() }()
	req, err := http.NewRequest("GET", url, nil)
	must(err)
	req.Header.Set("Range", fmt.Sprintf("bytes=%d-%d", off, off+n-1))
	client := http.Client{Transport: &http.Transport{TLSClientConfig: &tls.Config{InsecureSkipVerify: true}, DisableKeepAlives: true, DisableCompression: true, ReadBufferSize: 256 << 10}}
	resp, err := client.Do(req)
	if err != nil {
		res.Err = err.Error()
		return
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusPartialContent || resp.ContentLength != n {
		res.Err = fmt.Sprintf("status %s length %d", resp.Status, resp.ContentLength)
		return
	}
	buf := make([]byte, 256<<10)
	if rate > 0 {
		buf = buf[:64<<10]
	}
	var first time.Time
	for res.Bytes < n {
		m, err := resp.Body.Read(buf)
		if m > 0 {
			if res.Bytes == 0 {
				res.TTFB = ms()
				first = time.Now()
			}
			if !bytes.Equal(buf[:m], src[off+res.Bytes:off+res.Bytes+int64(m)]) {
				res.Err = mismatch(src, buf[:m], off+res.Bytes)
				return
			}
			if res.Bytes < 1<<20 && res.Bytes+int64(m) >= 1<<20 {
				res.T1M = ms()
			}
			res.Bytes += int64(m)
			if rate > 0 {
				due := first.Add(time.Duration(float64(res.Bytes) / rate * 1e9))
				if wait := time.Until(due); wait > 0 {
					time.Sleep(wait)
				} else if late := float64(-wait.Microseconds()) / 1000; late > 100 {
					// The player would have run dry: count it and restart the clock.
					res.NumStall++
					res.Late += late
					first = first.Add(-wait)
				}
			}
		}
		if err != nil && res.Bytes < n {
			res.Err = err.Error()
			return
		}
	}
	res.OK = true
	return
}

// mismatch tells zeroes from data that belongs to another place of the file.
func mismatch(src, got []byte, at int64) string {
	i := 0
	for got[i] == src[at+int64(i)] {
		i++
	}
	msg := fmt.Sprintf("data mismatch at %d", at+int64(i))
	tail := got[i:min(i+32, len(got))]
	if bytes.Count(tail, []byte{0}) == len(tail) {
		n := 0
		for i+n < len(got) && got[i+n] == 0 {
			n++
		}
		return fmt.Sprintf("%s: %d zero bytes", msg, n)
	}
	return fmt.Sprintf("%s: bytes belong to offset %d", msg, bytes.Index(src, tail))
}

func emit(v any) {
	must(json.NewEncoder(os.Stdout).Encode(v))
}

func get(args []string) {
	fs := flag.NewFlagSet("get", flag.ExitOnError)
	url := fs.String("url", "", "")
	file := fs.String("file", "", "source file to compare with")
	offs := fs.String("off", "0", "comma separated offsets, one parallel stream each")
	n := fs.Int64("len", 1<<30, "bytes per stream")
	rate := fs.Float64("rate", 0, "bytes/s per stream, 0 = unlimited")
	fs.Parse(args)
	src := mmap(*file)
	list := strings.Split(*offs, ",")
	out := make([]result, len(list))
	var wg sync.WaitGroup
	for i, o := range list {
		off, err := strconv.ParseInt(o, 10, 64)
		must(err)
		wg.Go(func() { out[i] = fetch(*url, src, off, *n, *rate) })
	}
	wg.Wait()
	emit(out)
}

func seek(args []string) {
	fs := flag.NewFlagSet("seek", flag.ExitOnError)
	url := fs.String("url", "", "")
	file := fs.String("file", "", "source file to compare with")
	count := fs.Int("n", 20, "seeks after the start request")
	n := fs.Int64("len", 8<<20, "bytes read after each seek")
	rngSeed := fs.Uint64("seed", 1, "")
	fs.Parse(args)
	src := mmap(*file)
	rng := rand.New(rand.NewPCG(*rngSeed, 0))
	out := []result{fetch(*url, src, 0, *n, 0)}
	for range *count {
		out = append(out, fetch(*url, src, rng.Int64N(int64(len(src))-*n), *n, 0))
	}
	emit(out)
}

// calib prints CPU seconds of two fixed jobs, to spot runs disturbed by the host: SHA-1 of
// 512 MiB on one core, and 4 parallel loopback transfers of 512 MiB each. The first alone
// misses slowdowns that hit memory and wakeups.
func calib() {
	cpu := func() float64 {
		var u syscall.Rusage
		must(syscall.Getrusage(syscall.RUSAGE_SELF, &u))
		return float64(u.Utime.Nano()+u.Stime.Nano()) / 1e9
	}
	start := cpu()
	buf := make([]byte, 1<<20)
	for range 512 {
		sha1.Sum(buf)
	}
	sha := cpu()
	ln, err := net.Listen("tcp4", "127.0.0.1:0")
	must(err)
	var wg sync.WaitGroup
	for range 4 {
		wg.Go(func() {
			c, err := net.Dial("tcp4", ln.Addr().String())
			must(err)
			defer c.Close()
			for range 32768 {
				_, err := c.Write(buf[:16<<10])
				must(err)
			}
		})
		c, err := ln.Accept()
		must(err)
		wg.Go(func() {
			defer c.Close()
			b := make([]byte, 128<<10)
			for {
				if _, err := c.Read(b); err != nil {
					return
				}
			}
		})
	}
	wg.Wait()
	fmt.Println(sha-start, cpu()-sha)
}
