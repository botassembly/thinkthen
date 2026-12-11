package consumer

import (
	"context"
	"encoding/json"
	"errors"
	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
	"reflect"
	"slices"
	"testing"
)

// Feature: typed selectors expose child answers in one expression and reject wrong names/types.
func TestTypedAnnotationSelectors(t *testing.T) {
	c := apiClientFor(t, tt.Config{Backend: tt.Stub})
	row, err := c.Annotate(context.Background(), tt.AnnotateQuestion{Questions: map[string]tt.AnnotationQuestion{"ready": tt.DecideQuestion{Question: "Ready?"}}}, "evidence")
	if err != nil {
		t.Fatal(err)
	}
	answers, err := row.Answer()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := tt.Answer(answers.Decide("ready")); err != nil {
		t.Fatal(err)
	}
	if _, err := tt.Answer(answers.Choose[string]("ready")); !errors.Is(err, tt.Code("usage.function")) {
		t.Fatalf("wrong child type: %v", err)
	}
	if _, err := tt.Answer(answers.Decide("absent")); !errors.Is(err, tt.Code("usage.name")) {
		t.Fatalf("missing child: %v", err)
	}
}

// Feature: ranked rows keep their original records across sorting and client cleanup.
func TestRankRetainsOriginalRecords(t *testing.T) {
	records := []any{"first", json.RawMessage([]byte(`{"id":"last","text":"last"}`)), any(nil), "fourth", json.RawMessage([]byte("null")), json.RawMessage([]byte("{bad")), string([]byte{0xff})}
	for _, stream := range []bool{false, true} {
		c := apiClientFor(t, tt.Config{Backend: tt.Stub})
		input := slices.Values(records)
		if stream {
			input = func(yield func(any) bool) {
				for _, record := range records {
					if !yield(record) {
						return
					}
				}
			}
		}
		var retained []tt.RankRow[any]
		for row, err := range c.Rank(context.Background(), tt.RankQuestion[string]{Question: "Priority?", Levels: []string{"low", "high"}}, input) {
			if err != nil {
				t.Fatal(err)
			}
			if row.Position() < 1 || row.Position() > len(records) || !reflect.DeepEqual(row.Item(), records[row.Position()-1]) {
				t.Fatalf("rank changed input: position %d item %v", row.Position(), row.Item())
			}
			retained = append(retained, row)
			c.Close()
		}
		if len(retained) != len(records) {
			t.Fatalf("rank lost records: %v", retained)
		}
		for _, row := range retained {
			if !reflect.DeepEqual(row.Item(), records[row.Position()-1]) {
				t.Fatalf("rank item expired: %v", row.Item())
			}
		}
	}
	c := apiClientFor(t, tt.Config{Backend: tt.Stub})
	for row, err := range c.Rank(context.Background(), tt.RankQuestion[string]{Question: "Priority?", Levels: []string{"low", "high"}, Top: 1}, slices.Values([]string{"first", "second", "third"})) {
		if err != nil {
			t.Fatal(err)
		}
		if row.Item() == "" {
			t.Fatal("top rank omitted original")
		}
	}
}

// Feature: a zero Batch leaves the batch to the library's default.
func TestBatchZeroUsesDefaults(t *testing.T) {
	c := apiClientFor(t, tt.Config{Backend: tt.Stub, Batch: 0})
	rows, err := tt.Collect(c.DecideAll(context.Background(), tt.DecideQuestion{Question: "Ready?"}, slices.Values([]string{"first", "second"})))
	if err != nil || len(rows) != 2 {
		t.Fatalf("default batch rejected: %v %v", rows, err)
	}
}
