//go:build cgo

package thinkthen

import (
	"context"
	"encoding/json"
	"errors"
	"iter"
	"sync"
)

// Client admits settings once and owns independent concurrent calls.
type Client struct {
	mu         sync.Mutex
	native     *nativeClient
	finalUsage *Usage
	usageError error
}

// New opens a client using cfg, with zero values selecting engine defaults.
func New(cfg Config) (*Client, error) {
	options, err := json.Marshal(map[string]any{"settings": cfg.settings(), "language": "go", "offsets": "utf8"})
	if err != nil {
		return nil, layerError("usage.settings", "")
	}
	native, err := openClient(options)
	if err != nil {
		return nil, err
	}
	return &Client{native: &native}, nil
}

// Close releases the client and prevents new calls; existing streams remain independent.
func (c *Client) Close() error {
	if c == nil {
		return nil
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.native != nil {
		usage, err := c.native.usage()
		c.usageError = err
		if err == nil {
			c.finalUsage = &usage
		}
		c.native.free()
		c.native = nil
	}
	return c.usageError
}

func closedError() error {
	err := layerError("usage.closed", "")
	if native, ok := err.(*Error); ok {
		native.closed = true
	}
	return err
}

func (c *Client) open(ctx context.Context, request []byte) (nativeCall, error) {
	if ctx == nil {
		return nativeCall{}, layerError("usage.argument", "")
	}
	if c == nil {
		return nativeCall{}, closedError()
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.native == nil {
		return nativeCall{}, closedError()
	}
	return openCall(c.native, request)
}

// Call runs any operation the library offers, from a request such as
// map[string]any{"operation": "ask", "question": ..., "records": ...}, and yields
// each result as the library's JSON. Records go in the request. Cancelling ctx
// stops the call.
func (c *Client) Call(ctx context.Context, request any) iter.Seq2[json.RawMessage, error] {
	return func(yield func(json.RawMessage, error) bool) {
		data, err := json.Marshal(request)
		if err != nil {
			yield(nil, layerError("usage.argument", ""))
			return
		}
		for result, err := range c.drive(ctx, data, nil, nil) {
			if !yield(result, err) {
				return
			}
		}
	}
}

// drive owns every native driving operation; the watcher goroutine only cancels,
// and it ends before the call is freed. Records come from input, already JSON.
// After every read, a non-nil settled holds the call's settled count.
func (c *Client) drive(ctx context.Context, request []byte, input iter.Seq[[]byte], settled *uint64) iter.Seq2[json.RawMessage, error] {
	return func(yield func(json.RawMessage, error) bool) {
		native, err := c.open(ctx, request)
		if err != nil {
			yield(nil, err)
			return
		}
		if ctx.Err() != nil {
			native.cancel()
		}
		done := make(chan struct{})
		joined := make(chan struct{})
		go func() {
			defer close(joined)
			select {
			case <-ctx.Done():
				native.cancel()
			case <-done:
			}
		}()
		defer func() { native.cancel(); close(done); <-joined; native.free() }()
		next, stop := func() ([]byte, bool) { return nil, false }, func() {}
		if input != nil {
			next, stop = iter.Pull(input)
		}
		defer stop()
		for {
			row, needsInput, err := native.next()
			if settled != nil {
				*settled = native.settled()
			}
			if err != nil {
				yield(nil, terminal(ctx, err))
				return
			}
			if row != nil {
				if !yield(row, nil) {
					return
				}
				continue
			}
			if !needsInput {
				return
			}
			record, more := next()
			if ctx.Err() != nil {
				native.cancel()
			} else if !more {
				native.end()
			} else if err = native.send(record); err != nil {
				yield(nil, err)
				return
			}
		}
	}
}

// terminal attaches the context's reason to a cancellation.
func terminal(ctx context.Context, err error) error {
	native, ok := err.(*Error)
	if !ok || !errors.Is(err, ErrCancelled) || ctx.Err() == nil {
		return err
	}
	native.cause = ctx.Err()
	if cause := context.Cause(ctx); cause != ctx.Err() {
		native.cause = errors.Join(ctx.Err(), cause)
	}
	return native
}
