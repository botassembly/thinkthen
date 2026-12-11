//go:build cgo

package thinkthen

import (
	"bytes"
	"encoding/json"
	"sort"
)

// Toolbox holds named saved questions, each as the library's question JSON.
type Toolbox struct{ entries map[string]json.RawMessage }

// NewToolbox keeps a copy of the named questions.
func NewToolbox(entries map[string]Question) Toolbox {
	out := make(map[string]json.RawMessage, len(entries))
	for name, q := range entries {
		fields, err := snapshot(q).questionJSON()
		if err == nil {
			out[name], err = json.Marshal(fields)
		}
		if err != nil {
			out[name] = nil
		}
	}
	return Toolbox{out}
}

// selectQuestion asks the library for the named question of function, so a
// missing name or another function is refused in the library's own words.
func selectQuestion[Q Question](t Toolbox, name string, function Function) (Q, error) {
	var zero Q
	saved, err := t.selected(name, function)
	if err != nil {
		return zero, err
	}
	var question savedQuestion
	if json.Unmarshal(saved, &question) != nil {
		return zero, layerError("usage.question", "")
	}
	typed, ok := question.typed().(Q)
	if !ok {
		return zero, layerError("usage.question", "")
	}
	return typed, nil
}

// selected runs the toolbox operation's select on the questions Go can write as JSON;
// an empty function selects the question of any function.
func (t Toolbox) selected(name string, function Function) (json.RawMessage, error) {
	if raw, ok := t.entries[name]; ok && raw == nil {
		return nil, layerError("usage.question", "")
	}
	entries := make(map[string]json.RawMessage, len(t.entries))
	for entry, raw := range t.entries {
		if raw != nil {
			entries[entry] = raw
		}
	}
	selection := map[string]any{"name": name}
	if function != "" {
		selection["function"] = function
	}
	saved, err := toolboxOperation(map[string]any{"questions": entries, "save": false, "select": selection})
	if err != nil {
		return nil, err
	}
	return saved.Questions[name], nil
}

// Decide selects a saved decide question.
func (t Toolbox) Decide(name string) (DecideQuestion, error) {
	return selectQuestion[DecideQuestion](t, name, FunctionDecide)
}

// Choose selects a saved choose question with its choices as C.
func (t Toolbox) Choose[C ~string](name string) (ChooseQuestion[C], error) {
	q, err := selectQuestion[ChooseQuestion[string]](t, name, FunctionChoose)
	return ChooseQuestion[C]{q.Question, q.Field, q.Name, q.Threshold, retype[C](q.Choices), retypeKeys[C](q.Descriptions)}, err
}

// Tag selects a saved tag question with its labels as C.
func (t Toolbox) Tag[C ~string](name string) (TagQuestion[C], error) {
	q, err := selectQuestion[TagQuestion[string]](t, name, FunctionTag)
	return TagQuestion[C]{q.Question, q.Field, q.Name, q.Threshold, retype[C](q.Labels), retypeKeys[C](q.Descriptions)}, err
}

// Score selects a saved score question with its levels as C.
func (t Toolbox) Score[C ~string](name string) (ScoreQuestion[C], error) {
	q, err := selectQuestion[ScoreQuestion[string]](t, name, FunctionScore)
	return ScoreQuestion[C]{q.Question, q.Field, q.Name, retype[C](q.Levels), retypeKeys[C](q.Descriptions)}, err
}

// Filter selects a saved filter question.
func (t Toolbox) Filter(name string) (FilterQuestion, error) {
	return selectQuestion[FilterQuestion](t, name, FunctionFilter)
}

// Rank selects a saved rank question with its levels as C.
func (t Toolbox) Rank[C ~string](name string) (RankQuestion[C], error) {
	q, err := selectQuestion[RankQuestion[string]](t, name, FunctionRank)
	return RankQuestion[C]{q.Question, q.Field, q.Name, retype[C](q.Levels), retypeKeys[C](q.Descriptions), q.Top}, err
}

// Find selects a saved find question.
func (t Toolbox) Find(name string) (FindQuestion, error) {
	return selectQuestion[FindQuestion](t, name, FunctionFind)
}

// Recognize selects a saved recognize question.
func (t Toolbox) Recognize(name string) (RecognizeQuestion, error) {
	return selectQuestion[RecognizeQuestion](t, name, FunctionRecognize)
}

// Relate selects a saved relate question.
func (t Toolbox) Relate(name string) (RelateQuestion, error) {
	return selectQuestion[RelateQuestion](t, name, FunctionRelate)
}

func retype[C ~string](values []string) []C {
	if values == nil {
		return nil
	}
	out := make([]C, len(values))
	for i, value := range values {
		out[i] = C(value)
	}
	return out
}

func retypeKeys[C ~string](values map[string]string) map[C]string {
	if values == nil {
		return nil
	}
	out := make(map[C]string, len(values))
	for key, value := range values {
		out[C(key)] = value
	}
	return out
}

// Questions returns an independent map of toolbox definitions.
func (t Toolbox) Questions() map[string]Question {
	out := make(map[string]Question, len(t.entries))
	for name, raw := range t.entries {
		var saved savedQuestion
		if json.Unmarshal(raw, &saved) == nil {
			out[name] = saved.typed()
		}
	}
	return out
}

// annotationEntry is a saved question inside an annotation form, sent as it was saved.
type annotationEntry struct{ raw json.RawMessage }

func (v annotationEntry) annotationQuestion() {}
func (v annotationEntry) definition() question {
	decoder := json.NewDecoder(bytes.NewReader(v.raw))
	decoder.UseNumber()
	var fields map[string]any
	if decoder.Decode(&fields) != nil {
		return question{invalid: true}
	}
	return question{fields: fields}
}

// Annotate selects saved questions, every one when no names are given, as one annotation form.
func (t Toolbox) Annotate(names ...string) (AnnotateQuestion, error) {
	if len(names) == 0 {
		for name := range t.entries {
			names = append(names, name)
		}
		sort.Strings(names)
	}
	children := make(map[string]AnnotationQuestion, len(names))
	for _, name := range names {
		raw, ok := t.entries[name]
		if !ok {
			// Selecting by name alone, the library refuses the missing name.
			_, err := t.selected(name, "")
			return AnnotateQuestion{}, err
		}
		children[name] = annotationEntry{raw}
	}
	return AnnotateQuestion{Questions: children}, nil
}

// ParseToolbox admits saved question entries through the library.
func ParseToolbox(data []byte) (Toolbox, error) {
	saved, err := toolboxOperation(map[string]any{"saved": string(data)})
	if err != nil {
		return Toolbox{}, err
	}
	return Toolbox{saved.Questions}, nil
}

// MarshalJSON saves named questions as the library saves them.
func (t Toolbox) MarshalJSON() ([]byte, error) {
	for _, raw := range t.entries {
		if raw == nil {
			return nil, layerError("usage.question", "")
		}
	}
	entries := t.entries
	if entries == nil {
		// The zero Toolbox holds no questions, written as an empty object, not null.
		entries = map[string]json.RawMessage{}
	}
	saved, err := toolboxOperation(map[string]any{"questions": entries})
	if err != nil {
		return nil, err
	}
	return []byte(saved.Saved), nil
}

// UnmarshalJSON replaces the toolbox only after the library admits it.
func (t *Toolbox) UnmarshalJSON(data []byte) error {
	value, err := ParseToolbox(data)
	if err == nil {
		*t = value
	}
	return err
}

// savedQuestion reads one question the library admitted and saved.
type savedQuestion struct {
	Function  Function
	Question  string
	Choices   []answerOption
	Labels    []answerOption
	Levels    []answerOption
	Kinds     []string
	Rules     []RelationRule
	Threshold json.RawMessage
	Field     string
	Top       int
	YesMeans  string `json:"yes_means"`
	NoMeans   string `json:"no_means"`
}

func (s savedQuestion) typed() Question {
	var cut Cut
	var threshold Threshold
	var band struct{ Low, High float64 }
	if json.Unmarshal(s.Threshold, &cut.value) == nil {
		cut.set = true
		threshold = cut
	} else if json.Unmarshal(s.Threshold, &band) == nil && len(s.Threshold) > 0 {
		threshold = Band(band.Low, band.High)
	}
	switch s.Function {
	case FunctionDecide:
		return DecideQuestion{s.Question, s.Field, "", s.YesMeans, s.NoMeans, threshold}
	case FunctionChoose:
		choices, descriptions := optionDomain(s.Choices)
		return ChooseQuestion[string]{s.Question, s.Field, "", cut, choices, descriptions}
	case FunctionTag:
		labels, descriptions := optionDomain(s.Labels)
		return TagQuestion[string]{s.Question, s.Field, "", cut, labels, descriptions}
	case FunctionScore:
		levels, descriptions := optionDomain(s.Levels)
		return ScoreQuestion[string]{s.Question, s.Field, "", levels, descriptions}
	case FunctionFilter:
		return FilterQuestion{s.Question, s.Field, "", s.YesMeans, s.NoMeans, cut}
	case FunctionRank:
		levels, descriptions := optionDomain(s.Levels)
		return RankQuestion[string]{s.Question, s.Field, "", levels, descriptions, s.Top}
	case FunctionFind:
		return FindQuestion{s.Question, s.Field, "", cut}
	case FunctionRecognize:
		return RecognizeQuestion{cut, s.Field, "", s.Kinds}
	}
	return RelateQuestion{cut, s.Field, "", s.Rules}
}

// answerOption is a saved answer name, alone or with its description.
type answerOption struct {
	Name        string
	Description *string
}

func (v *answerOption) UnmarshalJSON(data []byte) error {
	if err := json.Unmarshal(data, &v.Name); err == nil {
		return nil
	}
	type option answerOption
	return json.Unmarshal(data, (*option)(v))
}

func optionDomain(values []answerOption) ([]string, map[string]string) {
	names := make([]string, len(values))
	var descriptions map[string]string
	for i, value := range values {
		names[i] = value.Name
		if value.Description != nil {
			if descriptions == nil {
				descriptions = make(map[string]string)
			}
			descriptions[value.Name] = *value.Description
		}
	}
	return names, descriptions
}
