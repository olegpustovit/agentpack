package main

import (
	"bufio"
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"github.com/olegpustovit/agentpack/internal/state"
	"os"
	"os/exec"
	"path/filepath"
	"time"
)

type page struct {
	Site []byte
	Next int64
	Wire []byte
}

func must(e error) {
	if e != nil {
		panic(e)
	}
}
func child(mode, home, label string) {
	ctx := context.Background()
	s, e := state.Open(home)
	must(e)
	defer s.Close()
	switch mode {
	case "send":
		must(s.BindNode(ctx, label))
		must(s.WriteTransaction(ctx, func(tx *sql.Tx) error {
			if _, e := tx.Exec("INSERT INTO sessions(id,node_id,transport,harness) VALUES (?,?,'acp','codex')", label, label); e != nil {
				return e
			}
			body, _ := json.Marshal(map[string]any{"seq": 1, "content": label})
			_, e := tx.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES (?,1,?)", label, string(body))
			return e
		}))
		site, e := s.SiteID(ctx)
		must(e)
		wire, next, e := s.Replicator().LogPage(ctx, site, 0, 1<<20)
		must(e)
		must(json.NewEncoder(os.Stdout).Encode(page{site, next, wire}))
	case "receive":
		var p page
		must(json.NewDecoder(os.Stdin).Decode(&p))
		var rows []state.Change
		must(json.Unmarshal(p.Wire, &rows))
		reject, e := s.Replicator().ApplyLog(ctx, rows, p.Site, p.Next)
		must(e)
		if len(reject) != 0 {
			panic(fmt.Sprint(reject))
		}
		w, n, e := s.Replicator().LogPage(ctx, p.Site, 0, 1<<20)
		must(e)
		if n != p.Next || !bytes.Equal(w, p.Wire) {
			panic(fmt.Sprintf("wire difference %d/%d:\n%s\n%s", n, p.Next, w, p.Wire))
		}
		fallthrough
	case "check":
		var result, body string
		must(s.Reader.QueryRow("SELECT quick_check FROM pragma_quick_check").Scan(&result))
		must(s.Reader.QueryRow("SELECT body FROM conversation_events WHERE session_id=? AND seq=1", label).Scan(&body))
		if result != "ok" || !bytes.Contains([]byte(body), []byte(label)) {
			panic(result + " " + body)
		}
	case "contend":
		must(s.WriteTransaction(ctx, func(tx *sql.Tx) error {
			var value string
			if err := tx.QueryRow("SELECT value FROM mesh_settings WHERE key='overlap-probe'").Scan(&value); err != nil {
				return err
			}
			if value != "committed" {
				panic(value)
			}
			_, err := tx.Exec("INSERT INTO mesh_settings VALUES ('overlap-second','committed')")
			return err
		}))
	case "hold":
		must(s.WriteTransaction(ctx, func(tx *sql.Tx) error {
			if _, e := tx.Exec("INSERT INTO mesh_settings VALUES ('overlap-probe','committed')"); e != nil {
				return e
			}
			fmt.Println("ready")
			_, e := bufio.NewReader(os.Stdin).ReadByte()
			return e
		}))
	}
}
func command(exe, backend, mode, home, label string) *exec.Cmd {
	c := exec.Command(exe, "child", mode, home, label)
	if backend == "go" {
		c.Env = append(c.Environ(), "AGENTPACK_IMPL_DB=go", "AGENTPACK_LIB_DB=")
	} else {
		c.Env = append(c.Environ(), "AGENTPACK_IMPL_DB=", "AGENTPACK_LIB_DB="+backend, "AGENTPACK_IMPL_DB_APPLY=rust", "AGENTPACK_IMPL_DB_CAPTURE=rust")
	}
	return c
}
func output(c *exec.Cmd, b []byte) []byte {
	c.Stdin = bytes.NewReader(b)
	out, e := c.CombinedOutput()
	if e != nil {
		panic(fmt.Sprintf("%v: %s", e, out))
	}
	return out
}
func main() {
	if os.Args[1] == "child" {
		child(os.Args[2], os.Args[3], os.Args[4])
		return
	}
	exe, e := os.Executable()
	must(e)
	root, now, old := os.Args[1], os.Args[2], os.Args[3]
	for _, p := range [][2]string{{now, old}, {now, "go"}} {
		d, e := os.MkdirTemp(root, "peer-")
		must(e)
		a, b := filepath.Join(d, "a"), filepath.Join(d, "b")
		output(command(exe, p[1], "receive", b, "a"), output(command(exe, p[0], "send", a, "a"), nil))
		output(command(exe, p[0], "receive", a, "b"), output(command(exe, p[1], "send", b, "b"), nil))
		output(command(exe, p[1], "check", a, "b"), nil)
		output(command(exe, p[0], "check", b, "a"), nil)
		fmt.Printf("wire and rollback passed with %s\n", p[1])
	}
	for _, p := range [][2]string{{now, "go"}, {"go", now}} {
		d, e := os.MkdirTemp(root, "hold-")
		must(e)
		output(command(exe, p[0], "send", d, "probe"), nil)
		held := command(exe, p[0], "hold", d, "probe")
		in, e := held.StdinPipe()
		must(e)
		r, e := held.StdoutPipe()
		must(e)
		held.Stderr = os.Stderr
		must(held.Start())
		_, e = bufio.NewReader(r).ReadString('\n')
		must(e)
		other := command(exe, p[1], "contend", d, "probe")
		var out bytes.Buffer
		other.Stdout = &out
		other.Stderr = &out
		must(other.Start())
		time.Sleep(250 * time.Millisecond)
		_, e = in.Write([]byte{1})
		must(e)
		must(in.Close())
		must(held.Wait())
		e = other.Wait()
		fmt.Printf("competing writer with %s second: %v %s\n", p[1], e, out.String())
		output(command(exe, p[1], "check", d, "probe"), nil)
		if e != nil {
			panic(out.String())
		}
	}
}
