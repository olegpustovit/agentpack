package mcp

import (
	"context"
	_ "embed"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/third_party/qjs"
)

const (
	codeMemoryLimit  = 64 << 20
	codeBridgeBudget = 8 << 20
	codeStoreBudget  = 64 << 10
)

//go:embed code_runtime.js
var codePrelude string

func codeLoadFailure(ctx context.Context, err error) {
	_, event := obs.Start(ctx, "gateway.code_cell", "load_native")
	event.Fail(err)
	event.End()
}

var configureCodeVM = sync.OnceFunc(func() { qjs.SetMaxMemoryPages(codeMemoryLimit / (64 << 10)) })

type codeReply struct {
	id      int64
	data    string
	failure string
	bytes   int
}

type codeStore struct {
	values map[string]string
	bytes  int
}

func (e *codeEngine) runtimeOptions(ctx context.Context) qjs.Option {
	configureCodeVM()
	option := qjs.Option{
		Context: ctx, CloseOnContextDone: true, NoHostFS: true, NoHostModules: true,
		CacheDir: filepath.Join(e.m.home, "cache", "qjs"), MemoryLimit: codeMemoryLimit,
		QuickJSNG: e.quickJSNG, CacheExportedFunctions: true,
	}
	if os.Getenv("AGENTPACK_CODEMODE") != "off" && os.Getenv("AGENTPACK_CODEMODE_ENGINE") != "shipping" {
		option.InstantiateGuest = nativeCodeGuest(ctx)
	}
	return option
}

// run owns every QuickJS call for the cell, including promise settlement.
func (c *codeCell) run(cat *catalog, code string) (out codeExecuteOut) {
	ctx, stop := context.WithCancel(c.ctx)
	defer stop()
	exited := false
	defer func() {
		panicValue := recover()
		switch {
		case exited:
			out = codeExecuteOut{}
		case c.ctx.Err() != nil:
			out = cellError(c.ctx.Err().Error(), "")
		case panicValue != nil:
			out = cellError("Script runtime stopped (memory limit or VM trap)", "")
		}
	}()
	if len(code) > codeBridgeBudget || strings.ContainsRune(code, 0) {
		return cellError("Invalid script source", "")
	}

	option := c.e.runtimeOptions(ctx)
	rt, err := qjs.New(option)
	if err != nil && option.InstantiateGuest != nil && ctx.Err() == nil {
		codeLoadFailure(ctx, err)
		option.InstantiateGuest = nil
		rt, err = qjs.New(option)
	}
	if err != nil {
		return cellError("Could not start script runtime", "")
	}
	defer rt.Close()
	vm := rt.Context()
	undefined := vm.NewUndefined()
	defer undefined.Free()

	// The catalog is shared, but every binding and completion queue is per cell.
	calls := make(map[string]func(context.Context, json.RawMessage) (json.RawMessage, error))
	names := make(map[string]string)
	for _, entry := range cat.entries {
		if !codeExcluded[entry.name] {
			calls[entry.name] = entry.call
			names[entry.name], _, _ = strings.Cut(entry.description, ". ")
		}
	}
	calls["sh"] = c.callShell
	names["sh"] = codeShellDescription
	for _, tool := range codeFileTools {
		calls[tool.name] = c.callFile(tool.op)
		names[tool.name] = tool.description
	}
	catalogJSON, _ := json.Marshal(names)

	finished := false
	var nextID int64
	pending := make(map[int64]int)
	var inputBytes int
	var resultBytes atomic.Int64
	replies := make(chan codeReply, codeMaxPendingCalls)
	timers := make(map[int64]time.Time)
	bind := func(name string, fn func([]*qjs.Value) (*qjs.Value, error)) {
		vm.SetFunc(name, func(this *qjs.This) (*qjs.Value, error) {
			args := this.Args()
			defer func() {
				for _, arg := range args {
					arg.Free()
				}
			}()
			return fn(args)
		})
	}
	bind("__cell_start", func(args []*qjs.Value) (*qjs.Value, error) {
		if len(pending) >= codeMaxPendingCalls {
			return nil, errors.New("too many pending tool calls")
		}
		name := args[0].String()
		call := calls[name]
		if call == nil && strings.HasPrefix(name, "mcp__") {
			call = func(ctx context.Context, input json.RawMessage) (json.RawMessage, error) {
				return c.e.m.host.CallCodeMCPTool(ctx, name, input)
			}
		}
		if call == nil {
			return nil, errors.New("unknown tool")
		}
		data := args[1].String()
		if len(data) > codeBridgeBudget-inputBytes {
			return nil, errors.New("pending tool input exceeds byte limit")
		}
		nextID++
		id := nextID
		pending[id] = len(data)
		inputBytes += len(data)
		c.nested++
		go func() {
			var result json.RawMessage
			err := c.e.m.chatToolsOn(ctx, c.chat)
			if err == nil {
				if workerLogged(name) || name == "report_progress" {
					result, err = call(ctx, json.RawMessage(data))
				} else {
					result, err = c.callLoggedTool(ctx, name, json.RawMessage(data), call)
				}
			}
			if ctx.Err() != nil {
				return
			}
			reply := codeReply{id: id}
			if err != nil {
				message := err.Error()
				reply.failure = strings.Clone(message[:min(len(message), codeOutputBudget)])
				if reply.failure == "" {
					reply.failure = "tool failed"
				}
				result = nil
			}
			reply.bytes = len(result) + len(reply.failure)
			if resultBytes.Add(int64(reply.bytes)) > codeBridgeBudget {
				resultBytes.Add(-int64(reply.bytes))
				reply.bytes = 0
				reply.failure = "pending tool replies exceed byte limit"
			} else {
				reply.data = string(result)
			}
			select {
			case replies <- reply:
			case <-ctx.Done():
			}
		}()
		return vm.NewInt64(id), nil
	})
	bind("__cell_list", func(_ []*qjs.Value) (*qjs.Value, error) {
		tools, err := c.e.m.host.CodeMCPTools(ctx)
		if err != nil {
			return nil, err
		}
		names := make(map[string]string, len(tools))
		for _, tool := range tools {
			names[tool.Name], _, _ = strings.Cut(tool.Description, ". ")
		}
		data, err := json.Marshal(names)
		if err != nil {
			return nil, err
		}
		if len(data) > codeBridgeBudget {
			return nil, errors.New("connected tool catalog exceeds byte limit")
		}
		return vm.NewString(string(data)), nil
	})
	bind("__cell_timer", func(args []*qjs.Value) (*qjs.Value, error) {
		if len(timers) >= codeMaxPendingCalls {
			return nil, errors.New("too many pending timers")
		}
		nextID++
		timers[nextID] = time.Now().Add(time.Duration(args[0].Int32()) * time.Millisecond)
		return vm.NewInt64(nextID), nil
	})
	bind("__cell_clear", func(args []*qjs.Value) (*qjs.Value, error) {
		delete(timers, args[0].Int64())
		return nil, nil
	})
	bind("__cell_finish", func(args []*qjs.Value) (*qjs.Value, error) {
		if !finished {
			finished = true
			value := args[1].String()
			switch {
			case args[0].Bool():
				out = cellError(value, args[2].String())
			case value != "":
				out.resultBytes = len(value)
				if out.resultBytes <= codeOutputBudget {
					if err := json.Unmarshal([]byte(value), &out.Result); err != nil {
						out = cellError("Script result is not valid JSON", "")
					}
				}
			}
		}
		return nil, nil
	})
	bind("__cell_text", func(args []*qjs.Value) (*qjs.Value, error) {
		data := args[1].String()
		if args[0].Bool() {
			var plain string
			if err := json.Unmarshal([]byte(data), &plain); err != nil {
				return nil, err
			}
			data = plain
		}
		c.appendText(data)
		return nil, nil
	})
	bind("__cell_image", func(args []*qjs.Value) (*qjs.Value, error) {
		return nil, c.appendImage(args[0].String())
	})
	bind("__cell_store", func(args []*qjs.Value) (*qjs.Value, error) {
		return nil, c.storeValue(args[0].String(), args[1].String())
	})
	bind("__cell_load", func(args []*qjs.Value) (*qjs.Value, error) {
		key := args[0].String()
		c.e.mu.Lock()
		data := "null"
		if store := c.e.store[c.chat]; store != nil && store.values[key] != "" {
			data = store.values[key]
		}
		c.e.mu.Unlock()
		return vm.NewString(data), nil
	})
	bind("__cell_yield", func(_ []*qjs.Value) (*qjs.Value, error) {
		c.yieldOutput()
		return nil, nil
	})
	bind("__cell_exit", func(_ []*qjs.Value) (*qjs.Value, error) {
		exited = true
		stop()
		return nil, nil
	})

	prelude, err := vm.Eval("prelude", qjs.Code(codePrelude))
	if err != nil {
		return cellError("Could not initialize script runtime", "")
	}
	defer prelude.Free()
	catalogArg := vm.NewString(string(catalogJSON))
	defer catalogArg.Free()
	dispatch, err := vm.Invoke(prelude, undefined, catalogArg)
	if err != nil {
		return cellError("Could not bind script runtime", "")
	}
	defer dispatch.Free()

	main, err := vm.Eval("cell", qjs.Code("(async () => {\n"+code+"\n})"))
	if err != nil {
		return cellError(err.Error(), "")
	}
	defer main.Free()
	start := dispatch.GetPropertyStr("start")
	defer start.Free()
	resume := dispatch.GetPropertyStr("resume")
	defer resume.Free()
	value, err := vm.Invoke(start, undefined, main)
	if err != nil {
		return cellError(err.Error(), "")
	}
	value.Free()

	for {
		// QJS_Eval drains pending promise jobs. The evaluated code is inert
		// and independent of the script's globals and prototypes.
		turn, err := vm.Eval("turn", qjs.Code("0"))
		if err != nil {
			return cellError(err.Error(), "")
		}
		turn.Free()
		if finished {
			return out
		}
		reply, timer, err := c.nextCodeTurn(replies, timers)
		if err != nil {
			return cellError(err.Error(), "")
		}
		if !timer {
			inputBytes -= pending[reply.id]
			delete(pending, reply.id)
			resultBytes.Add(-int64(reply.bytes))
		}
		if err := resumeCodeVM(vm, resume, undefined, reply, timer); err != nil {
			return cellError(err.Error(), "")
		}
	}
}

func (c *codeCell) nextCodeTurn(replies <-chan codeReply, timers map[int64]time.Time) (codeReply, bool, error) {
	if err := c.ctx.Err(); err != nil {
		return codeReply{}, false, err
	}
	var id int64
	var at time.Time
	for candidate, due := range timers {
		if id == 0 || due.Before(at) || (due.Equal(at) && candidate < id) {
			id, at = candidate, due
		}
	}
	var alarm <-chan time.Time
	if id != 0 {
		timer := time.NewTimer(time.Until(at))
		defer timer.Stop()
		alarm = timer.C
	}
	select {
	case reply := <-replies:
		return reply, false, nil
	case <-alarm:
		delete(timers, id)
		return codeReply{id: id}, true, nil
	case <-c.ctx.Done():
		return codeReply{}, false, c.ctx.Err()
	}
}

func resumeCodeVM(vm *qjs.Context, resume, undefined *qjs.Value, reply codeReply, timer bool) error {
	id := vm.NewInt64(reply.id)
	defer id.Free()
	isTimer := vm.NewBool(timer)
	defer isTimer.Free()
	// JSON preserves NUL bytes in tool errors and results when crossing the C-string boundary.
	data, _ := json.Marshal([2]string{reply.failure, reply.data})
	arg := vm.NewString(string(data))
	defer arg.Free()
	value, err := vm.Invoke(resume, undefined, id, isTimer, arg)
	if err == nil {
		value.Free()
	}
	return err
}

func (c *codeCell) storeValue(key, value string) error {
	c.e.mu.Lock()
	defer c.e.mu.Unlock()
	store := c.e.store[c.chat]
	if store == nil {
		store = &codeStore{values: make(map[string]string)}
	}
	delta := len(value) - len(store.values[key])
	if _, exists := store.values[key]; !exists {
		delta += len(key) + 64
	}
	if store.bytes+delta > codeStoreBudget || c.e.storeBytes+delta > codeMemoryLimit {
		return errors.New("code store byte limit exceeded")
	}
	store.values[key] = value
	store.bytes += delta
	c.e.storeBytes += delta
	c.e.store[c.chat] = store
	return nil
}

// workerLogged tools open their own rows on the chat's worker.
func workerLogged(name string) bool {
	for _, tool := range codeFileTools {
		if tool.name == name {
			return true
		}
	}
	return name == "sh"
}
