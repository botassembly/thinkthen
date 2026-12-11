package consumer

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
)

// Feature: a caller who spends time on each row pays for no extra backend requests.
func TestSlowReaderPaysForNoExtraRequests(t *testing.T) {
	path := filepath.Join(t.TempDir(), "case.json")
	if err := os.WriteFile(path, []byte(`{"replies":[{"probability":0.9}]}`), 0o600); err != nil {
		t.Fatal(err)
	}
	b := startBackend(t, path)
	c := apiClientFor(t, tt.Config{URL: b.url, APIKey: tt.APIKey("loopback-only"), Batch: 20})
	messages := make([]string, 200)
	for i := range messages {
		messages[i] = fmt.Sprintf("message %d", i)
	}
	read := 0
	for row, err := range c.DecideAll(context.Background(), tt.DecideQuestion{Question: "Ready?"}, slices.Values(messages)) {
		if err != nil {
			t.Fatal(err)
		}
		read++
		if row.Position() != read || row.Item() != messages[read-1] {
			t.Fatalf("row %d holds %q at position %d", read, row.Item(), row.Position())
		}
		// Time spent on a row is the caller's, not an idle source's.
		if read%20 == 1 {
			time.Sleep(300 * time.Millisecond)
		}
	}
	if read != len(messages) {
		t.Fatalf("read %d rows", read)
	}
	if got := b.command(t, "count"); got != "10" {
		t.Fatalf("%s backend requests; want 10", got)
	}
}
