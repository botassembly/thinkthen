package consumer

import (
	"encoding/json"
	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
	"os"
	"regexp"
	"slices"
	"testing"
)

// Feature: public function, status and backend names are the engine contract's names.
func TestEnumsMatchEngineContract(t *testing.T) {
	data, err := os.ReadFile(os.Getenv("THINKTHEN_CONTRACT"))
	if err != nil {
		t.Fatal(err)
	}
	var contract map[string][]struct{ Name string }
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		t.Fatal(err)
	}
	contract = map[string][]struct{ Name string }{}
	for _, key := range []string{"functions", "statuses", "backends"} {
		var values []struct{ Name string }
		if err := json.Unmarshal(raw[key], &values); err != nil {
			t.Fatal(err)
		}
		contract[key] = values
	}
	public := map[string][]string{
		"functions": {string(tt.FunctionDecide), string(tt.FunctionChoose), string(tt.FunctionTag), string(tt.FunctionScore), string(tt.FunctionFilter), string(tt.FunctionFind), string(tt.FunctionRecognize), string(tt.FunctionRelate), string(tt.FunctionRank), string(tt.FunctionAnnotate)},
		"statuses":  {string(tt.Answered), string(tt.Unsure), string(tt.Failed)},
		"backends":  {string(tt.SystemOne), string(tt.OpenAI), string(tt.Stub)},
	}
	for key, names := range public {
		if len(contract[key]) != len(names) {
			t.Fatalf("%s: contract has %d, Go has %d", key, len(contract[key]), len(names))
		}
		for _, entry := range contract[key] {
			if !slices.Contains(names, entry.Name) {
				t.Fatalf("%s: Go lacks %q", key, entry.Name)
			}
		}
	}
}

// Feature: boundary tags follow the engine's TAGS until the schema declares those keys.
func TestBoundaryTagsMatchEngineSource(t *testing.T) {
	data, err := os.ReadFile(os.Getenv("THINKTHEN_BOUNDARY_SOURCE"))
	if err != nil {
		t.Fatal(err)
	}
	block := regexp.MustCompile(`(?s)const TAGS:.*?= \[(.*?)\n\];`).FindSubmatch(data)
	if len(block) != 2 {
		t.Fatal("engine TAGS declaration missing")
	}
	tags := regexp.MustCompile(`\(\s*"([A-Z]+)"\s*,`).FindAllSubmatch(block[1], -1)
	values := map[tt.BoundaryTag]bool{}
	for _, tag := range tags {
		var value tt.BoundaryTag
		if err := value.UnmarshalText(tag[1]); err != nil {
			t.Fatalf("missing boundary tag %s: %v", tag[1], err)
		}
		if value == 0 || values[value] {
			t.Fatal("duplicate boundary value")
		}
		values[value] = true
	}
	for _, value := range []tt.BoundaryTag{tt.Begin, tt.Inside, tt.End, tt.Single, tt.Out} {
		if !values[value] {
			t.Fatalf("extra public boundary value %d", value)
		}
	}
	if len(values) == 0 {
		t.Fatal("engine TAGS is empty")
	}
	var unknown tt.BoundaryTag
	if unknown.UnmarshalText([]byte("unknown")) == nil {
		t.Fatal("unknown boundary tag accepted")
	}
}
