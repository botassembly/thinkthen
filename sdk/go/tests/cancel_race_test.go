package consumer

import (
	"context"
	"errors"
	"fmt"
	"runtime"
	"slices"
	"sync"
	"testing"
	"time"

	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
)

// Feature: cancelling a context races the end of its call and the client's
// Close, and no cancel reaches a call after it is freed. Run under -race.
func TestCancelRacesTheEndOfEveryCallAndClose(t *testing.T) {
	c, err := tt.New(tt.Config{Backend: tt.Stub})
	if err != nil {
		t.Fatal(err)
	}
	records := make([]string, 32)
	for i := range records {
		records[i] = fmt.Sprintf("record %d", i)
	}
	question := tt.DecideQuestion{Question: "Ready?"}
	request := map[string]any{"operation": "ask", "records": records,
		"question": map[string]any{"function": "decide", "question": "Ready?"}}
	before := runtime.NumGoroutine()
	failures := make(chan error, 1024)
	var workers sync.WaitGroup
	closeAt := make(chan struct{})
	for worker := range 16 {
		workers.Go(func() {
			for round := range 40 {
				if worker == 0 && round == 30 {
					close(closeAt)
				}
				ctx, cancel := context.WithCancel(context.Background())
				var err error
				switch (worker + round) % 5 {
				case 0: // cancelled before the call opens
					cancel()
					_, err = tt.Collect(c.DecideAll(ctx, question, slices.Values(records)))
				case 1: // cancelled from another goroutine while rows stream
					go cancel()
					_, err = tt.Collect(c.DecideAll(ctx, question, slices.Values(records)))
				case 2: // the caller breaks, and the cancel races the free
					for _, err = range c.DecideAll(ctx, question, slices.Values(records)) {
						go cancel()
						break
					}
				case 3: // the cancel races the natural end of the call
					go func() { time.Sleep(time.Duration(round%4) * 50 * time.Microsecond); cancel() }()
					for _, err = range c.Call(ctx, request) {
						if err != nil {
							break
						}
					}
				default: // cancelled after the call is over
					_, err = tt.Collect(c.DecideAll(ctx, question, slices.Values(records)))
				}
				cancel()
				if err != nil && !errors.Is(err, tt.ErrCancelled) && !errors.Is(err, tt.ErrClosed) {
					failures <- fmt.Errorf("worker %d round %d: %w", worker, round, err)
				}
			}
		})
	}
	<-closeAt
	_ = c.Close()
	joined := make(chan struct{})
	go func() { workers.Wait(); close(joined) }()
	receiveBefore(t, joined, time.Now().Add(60*time.Second))
	close(failures)
	for err := range failures {
		t.Error(err)
	}
	// Every call joins its watcher before it frees the call, so none outlives its loop.
	deadline := time.Now().Add(5 * time.Second)
	for runtime.NumGoroutine() > before && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	if after := runtime.NumGoroutine(); after > before {
		t.Fatalf("%d goroutines outlived their calls", after-before)
	}
}
