//go:build cgo

package thinkthen

import "reflect"

// Function names one of the ten semantic functions, as the library names it.
type Function string

const (
	FunctionDecide    Function = "decide"
	FunctionChoose    Function = "choose"
	FunctionTag       Function = "tag"
	FunctionScore     Function = "score"
	FunctionFilter    Function = "filter"
	FunctionFind      Function = "find"
	FunctionRecognize Function = "recognize"
	FunctionRelate    Function = "relate"
	FunctionRank      Function = "rank"
	FunctionAnnotate  Function = "annotate"
)

// String returns the function's name.
func (f Function) String() string { return string(f) }

// Threshold is a cutoff or not-sure band for a question.
type Threshold interface{ threshold() }

// Cut holds one probability cutoff.
type Cut struct {
	value float64
	set   bool
}

// BandValue holds the low and high bounds of a not-sure band.
type BandValue struct{ low, high float64 }

func (Cut) threshold()       {}
func (BandValue) threshold() {}

// Cutoff selects a single probability cutoff.
func Cutoff(p float64) Cut { return Cut{p, true} }

// Band selects the low and high bounds of a not-sure band.
func Band(low, high float64) BandValue { return BandValue{low, high} }

// thresholdJSON writes a threshold as the library reads it; ok is false for a nil pointer.
func thresholdJSON(t Threshold) (value any, ok bool) {
	switch v := t.(type) {
	case nil:
		return nil, true
	case Cut:
		if v.set {
			return v.value, true
		}
		return nil, true
	case BandValue:
		return map[string]float64{"low": v.low, "high": v.high}, true
	case *Cut:
		if v != nil {
			return thresholdJSON(*v)
		}
	case *BandValue:
		if v != nil {
			return thresholdJSON(*v)
		}
	}
	return nil, false
}

// RelationRule describes a named relationship between source and target kinds.
type RelationRule struct {
	// Source names the source entity kind.
	Source string `json:"source"`
	// Target names the target entity kind.
	Target string `json:"target"`
	// Relation names the relationship.
	Relation string `json:"relation"`
	// Reads describes the relationship in words.
	Reads string `json:"reads,omitempty"`
	// Either allows the relationship in either direction.
	Either bool `json:"either,omitempty"`
}

// question is a typed question written as the library's question JSON.
type question struct {
	fields  map[string]any
	name    string
	invalid bool
}

// Question is a sealed typed toolbox question.
type Question interface{ question() }

// AnnotationQuestion is a sealed question that can be used inside an annotation.
type AnnotationQuestion interface{ annotationQuestion() }

// newQuestion starts a question's JSON with the members every function shares.
func newQuestion(function Function, field, name string, threshold Threshold) question {
	q := question{fields: map[string]any{"function": function}, name: name}
	if field != "" {
		q.fields["field"] = field
	}
	value, ok := thresholdJSON(threshold)
	q.invalid = !ok
	if value != nil {
		q.fields["threshold"] = value
	}
	return q
}

func (q question) set(name, value string) question {
	if value != "" {
		q.fields[name] = value
	}
	return q
}

// options writes answer names, each with its description when it has one. A description
// for no listed name goes in "descriptions", where the library refuses it.
func (q question) options(member string, names []string, descriptions map[string]string) question {
	remaining := make(map[string]string, len(descriptions))
	for name, description := range descriptions {
		remaining[name] = description
	}
	list := make([]any, len(names))
	for i, name := range names {
		list[i] = name
		if description, ok := remaining[name]; ok {
			list[i] = map[string]string{"name": name, "description": description}
			delete(remaining, name)
		}
	}
	q.fields[member] = list
	if len(remaining) > 0 {
		q.fields["descriptions"] = remaining
	}
	return q
}

func names[C ~string](values []C) []string {
	out := make([]string, len(values))
	for i, value := range values {
		out[i] = string(value)
	}
	return out
}

func describedNames[C ~string](values map[C]string) map[string]string {
	out := make(map[string]string, len(values))
	for key, value := range values {
		out[string(key)] = value
	}
	return out
}

func snapshot(value any) question {
	if value == nil {
		return question{invalid: true}
	}
	if v := reflect.ValueOf(value); v.Kind() == reflect.Pointer && v.IsNil() {
		return question{invalid: true}
	}
	if q, ok := value.(interface{ definition() question }); ok {
		return q.definition()
	}
	return question{invalid: true}
}

// questionJSON gives the question's JSON, with every annotation entry inside it.
func (q question) questionJSON() (map[string]any, error) {
	if q.invalid {
		return nil, layerError("usage.question", "")
	}
	children, ok := q.fields["questions"].(map[string]question)
	if !ok {
		return q.fields, nil
	}
	fields := make(map[string]any, len(q.fields))
	for key, value := range q.fields {
		fields[key] = value
	}
	entries := make(map[string]any, len(children))
	for name, child := range children {
		entry, err := child.questionJSON()
		if err != nil {
			return nil, err
		}
		entries[name] = entry
	}
	fields["questions"] = entries
	return fields, nil
}
