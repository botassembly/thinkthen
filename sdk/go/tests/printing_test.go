package consumer

import (
	"context"
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"testing"

	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
)

// Feature: printing public results shows answers and preserves uncertainty.
func TestReadableResults(t *testing.T) {
	c := apiClientFor(t, tt.Config{Backend: tt.Stub})
	ctx := context.Background()
	for _, status := range []tt.Status{tt.Answered, tt.Unsure, tt.Failed} {
		q := tt.DecideQuestion{Question: "Ready?"}
		record := json.RawMessage([]byte(`{"id":"case-a","body":"evidence"}`))
		if status == tt.Unsure {
			q.Threshold = tt.Band(0.01, 1)
		}
		if status == tt.Failed {
			q.Field = "/missing"
		}
		row := collect(t, c.DecideAll(ctx, q, slices.Values([]json.RawMessage{record})))[0]
		printed := fmt.Sprint(row)
		if strings.HasPrefix(printed, "{{") || len(printed) > 160 {
			t.Fatalf("unreadable row: %s", printed)
		}
		if status != tt.Answered && !strings.Contains(printed, status.String()) {
			t.Fatalf("status hidden: %s", printed)
		}
		if status == tt.Failed && !strings.Contains(printed, "record.missing") {
			t.Fatalf("failure hidden: %s", printed)
		}
		if printed != fmt.Sprintf("%#v", row) {
			t.Fatalf("GoString exposes implementation: %#v", row)
		}
		id, ok := row.ID()
		if !ok || fmt.Sprint(id) != "case-a" {
			t.Fatalf("unreadable ID: %v", id)
		}
	}
	row, err := c.Annotate(ctx, tt.AnnotateQuestion{Questions: map[string]tt.AnnotationQuestion{"ready": tt.DecideQuestion{Question: "Ready?"}}}, "evidence")
	if err != nil {
		t.Fatal(err)
	}
	annotations, ok := valueOf(row)
	if !ok {
		t.Fatal("missing annotations")
	}
	printed := fmt.Sprint(annotations)
	if !strings.Contains(printed, "ready=") || len(printed) > 160 {
		t.Fatalf("unreadable annotations: %s", printed)
	}
}

// Feature: a row of each function prints as the core's text, which counts characters
// where Go's answers count bytes.
func TestRowsPrintTheCoresText(t *testing.T) {
	b := startBackend(t, "--guide-scenario", "relations")
	c := apiClientFor(t, tt.Config{URL: b.url, APIKey: tt.APIKey("loopback-only")})
	ctx := context.Background()
	text := "Morgan works for Éxample Group."
	decision, err := c.Decide(ctx, tt.DecideQuestion{Question: "Ready?"}, text)
	if err != nil || decision.String() != "true" {
		t.Fatal("decision did not print its answer")
	}
	choice, err := c.Choose(ctx, tt.ChooseQuestion[guideTopic]{Question: "Topic?", Choices: []guideTopic{guideBilling, guideOther}}, text)
	if err != nil || choice.String() != "billing" {
		t.Fatal("choice did not print its model words")
	}
	tags, err := c.Tag(ctx, tt.TagQuestion[guideTopic]{Question: "Topics?", Labels: []guideTopic{guideBilling, guideShipping}}, text)
	if err != nil || tags.String() != "billing\tshipping" {
		t.Fatal("tag did not use tab separators")
	}
	found, err := c.Find(ctx, tt.FindQuestion{Question: "Action?"}, "é\nPlease refund my order.")
	if err != nil || found.String() != "Please refund my order." {
		t.Fatal("find did not print its line")
	}
	relations, err := c.Relate(ctx, tt.RelateQuestion{Rules: []tt.RelationRule{{Source: "person", Target: "organization", Relation: "works_for"}}}, text)
	if err != nil || relations.String() != "Morgan --works_for--> Éxample Group" {
		t.Fatal("relation did not print its model words")
	}
	ranked, err := tt.Collect(c.Rank(ctx, tt.RankQuestion[guideUrgency]{Question: "Priority?", Levels: []guideUrgency{guideRoutine, guideUrgent}}, slices.Values([]string{"first", "second"})))
	if err != nil || len(ranked) != 2 || ranked[0].String() != "1" || ranked[1].String() != "2" {
		t.Fatal("rank did not print its positions")
	}
	names, err := c.Recognize(ctx, tt.RecognizeQuestion{Kinds: []string{"person", "organization"}}, text)
	if err != nil {
		t.Fatal(err)
	}
	expected := "person: Morgan (0..6)\torganization: Éxample Group (17..30)"
	if names.String() != expected {
		t.Fatalf("printed names changed: %s", names)
	}
	form, err := c.Annotate(ctx, tt.AnnotateQuestion{Questions: map[string]tt.AnnotationQuestion{"names": tt.RecognizeQuestion{Kinds: []string{"person", "organization"}}}}, text)
	if err != nil {
		t.Fatal(err)
	}
	entries, err := form.Answer()
	if err != nil {
		t.Fatal(err)
	}
	child, err := entries.Recognize("names")
	if err != nil {
		t.Fatal(err)
	}
	if child.String() != expected || form.String() != "names="+expected {
		t.Fatal("form child printing differs from the row")
	}
	live, err := child.Answer()
	if err != nil || len(live) != 2 || live[1].End != 31 {
		t.Fatal("printing changed live byte offsets")
	}
	score, err := c.Score(ctx, tt.ScoreQuestion[string]{Question: "Priority?", Levels: []string{"low", "high"}}, text)
	if err != nil || score.String() != "1" {
		t.Fatalf("score did not print its number: %v", score)
	}
}
