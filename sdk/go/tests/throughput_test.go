package consumer

import (
	"context"
	"fmt"
	"testing"
	"time"

	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
)

// Feature: a stream of stub rows reaches the caller whole; the log gives rows per second.
func TestStubThroughput(t *testing.T) {
	c := apiClientFor(t, tt.Config{Backend: tt.Stub})
	const count = 20000
	input := func(yield func(string) bool) {
		for i := 0; i < count; i++ {
			if !yield(fmt.Sprintf("record %d", i)) {
				return
			}
		}
	}
	start := time.Now()
	rows, err := tt.Collect(c.DecideAll(context.Background(), tt.DecideQuestion{Question: "Ready?"}, input))
	elapsed := time.Since(start)
	if err != nil || len(rows) != count || rows[count-1].Position() != count {
		t.Fatalf("stream lost rows: %d %v", len(rows), err)
	}
	t.Logf("stub throughput: %d rows in %v, %.0f rows per second", count, elapsed, float64(count)/elapsed.Seconds())
}
