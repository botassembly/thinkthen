package consumer

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"testing"
	"weak"

	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
)

// heldRecord is a record whose liveness a weak pointer can observe.
type heldRecord struct {
	Text string `json:"text"`
}

// Feature: a filter over records sent one at a time frees each record the call has settled,
// so it holds only the records still in flight and the failed ones, even when it keeps none.
func TestSourceCasesHoldOnlyRecordsInFlight(t *testing.T) {
	directory := filepath.Join(os.Getenv("THINKTHEN_CASES"), "typed")
	raw, err := os.ReadFile(filepath.Join(directory, "manifest.json"))
	if err != nil {
		t.Fatal(err)
	}
	var manifest struct {
		SourceCases []string `json:"source_cases"`
		Backends    []string
		Client      struct{ Model string }
	}
	if err = json.Unmarshal(raw, &manifest); err != nil || len(manifest.SourceCases) == 0 {
		t.Fatal("the manifest has no source cases", err)
	}
	for _, name := range manifest.SourceCases {
		path := filepath.Join(directory, name)
		raw, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		var c struct {
			Request struct{ Question struct{ Question string } }
			Client  struct{ Batch int }
			Source  struct {
				Count      int
				Odd, Even  string
				EmptyEvery int `json:"empty_every"`
				EmptyFrom  int `json:"empty_from"`
			}
			Expected struct {
				Error      string
				Kept       int
				FailedItem string `json:"failed_item"`
				Failed     []int
				MaxHeld    int `json:"max_held"`
				HeldAfter  int `json:"held_after"`
			}
		}
		if err = json.Unmarshal(raw, &c); err != nil {
			t.Fatal(err)
		}
		for _, wire := range manifest.Backends {
			t.Run(name+"/"+wire, func(t *testing.T) {
				b := startBackend(t, path)
				backend := tt.SystemOne
				if wire == "openai" {
					backend = tt.OpenAI
				}
				client, err := tt.New(tt.Config{Backend: backend, Model: manifest.Client.Model, URL: b.url, APIKey: tt.APIKey("loopback-only"), Batch: c.Client.Batch, Retry: retryFor(&apiRetry{})})
				if err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() { _ = client.Close() })
				var made []weak.Pointer[heldRecord]
				alive := func() int {
					runtime.GC()
					count := 0
					for _, record := range made {
						if record.Value() != nil {
							count++
						}
					}
					return count
				}
				kept, peak := 0, 0
				source := func(yield func(*heldRecord) bool) {
					for n := 1; n <= c.Source.Count; n++ {
						peak = max(peak, alive())
						text := ""
						if c.Source.EmptyEvery == 0 || n%c.Source.EmptyEvery != c.Source.EmptyFrom {
							text = map[bool]string{true: c.Source.Odd, false: c.Source.Even}[n%2 == 1]
							text = strings.ReplaceAll(text, "{n}", strconv.Itoa(n))
						}
						record := &heldRecord{Text: text}
						made = append(made, weak.Make(record))
						if !yield(record) {
							return
						}
					}
				}
				question := tt.FilterQuestion{Question: c.Request.Question.Question, Field: "/text"}
				var failed []int
				for item, err := range client.Filter(context.Background(), question, source) {
					if err != nil {
						var failure *tt.FilterError[*heldRecord]
						var native *tt.Error
						if !errors.As(err, &failure) || !errors.As(err, &native) || native.Code().String() != c.Expected.Error {
							t.Fatalf("filter ended with %v", err)
						}
						for _, row := range failure.Rows {
							failed = append(failed, row.Position())
							if row.Item() == nil || row.Item().Text != c.Expected.FailedItem {
								t.Fatalf("failed row %d carries %+v", row.Position(), row.Item())
							}
						}
						break
					}
					kept++
					if !strings.HasPrefix(item.Text, "keep") {
						t.Fatalf("kept %q", item.Text)
					}
					peak = max(peak, alive())
				}
				if kept != c.Expected.Kept || !slices.Equal(failed, c.Expected.Failed) {
					t.Fatalf("kept %d, failed %v", kept, failed)
				}
				if peak > c.Expected.MaxHeld {
					t.Fatalf("%d records held at once; at most %d", peak, c.Expected.MaxHeld)
				}
				if after := alive(); after != c.Expected.HeldAfter {
					t.Fatalf("%d records held after the call", after)
				}
				t.Logf("at most %d records held", peak)
			})
		}
	}
}
