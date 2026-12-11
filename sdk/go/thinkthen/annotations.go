//go:build cgo

package thinkthen

import (
	"encoding/json"
	"fmt"
	"iter"
	"sort"
)

// Annotation is a sealed typed child outcome with its function identity.
type Annotation interface {
	Function() Function
	annotation()
}

// Annotations holds child outcomes by question name.
type Annotations struct {
	entries map[string]Annotation
	row     json.RawMessage
}

// String is the core's text for the annotate row these answers came from.
func (a Annotations) String() string { return rowText(a.row) }

// GoString provides the same concise representation as String.
func (a Annotations) GoString() string { return a.String() }

// Get returns the named annotation, if present.
func (a Annotations) Get(name string) (Annotation, bool) {
	v, ok := a.entries[name]
	return v, ok
}

// Names returns annotation names in sorted order.
func (a Annotations) Names() []string {
	names := make([]string, 0, len(a.entries))
	for n := range a.entries {
		names = append(names, n)
	}
	sort.Strings(names)
	return names
}

// DecideAnnotation is a typed decide child outcome.
type DecideAnnotation struct{ Entry[bool, NoDetail] }

func (DecideAnnotation) annotation() {}

// Function returns the annotation function.
func (DecideAnnotation) Function() Function { return FunctionDecide }

// ChooseAnnotation is a typed choose child outcome.
type ChooseAnnotation[C ~string] struct{ Entry[C, LabelsDetail] }

func (ChooseAnnotation[C]) annotation() {}

// Function returns the annotation function.
func (ChooseAnnotation[C]) Function() Function { return FunctionChoose }

// TagAnnotation is a typed tag child outcome.
type TagAnnotation[C ~string] struct{ Entry[[]C, LabelsDetail] }

func (TagAnnotation[C]) annotation() {}

// Function returns the annotation function.
func (TagAnnotation[C]) Function() Function { return FunctionTag }

// ScoreAnnotation is a typed score child outcome.
type ScoreAnnotation struct{ Entry[float64, LevelsDetail] }

func (ScoreAnnotation) annotation() {}

// Function returns the annotation function.
func (ScoreAnnotation) Function() Function { return FunctionScore }

// FindAnnotation is a typed find child outcome.
type FindAnnotation struct{ Entry[*Span, NoDetail] }

func (FindAnnotation) annotation() {}

// Function returns the annotation function.
func (FindAnnotation) Function() Function { return FunctionFind }

// RecognizeAnnotation is a typed recognize child outcome.
type RecognizeAnnotation struct{ Entry[[]Name, RecognizeDetail] }

func (RecognizeAnnotation) annotation() {}

// Function returns the annotation function.
func (RecognizeAnnotation) Function() Function { return FunctionRecognize }

// RelateAnnotation is a typed relate child outcome.
type RelateAnnotation struct{ Entry[[]Relation, PairsDetail] }

func (RelateAnnotation) annotation() {}

// Function returns the annotation function.
func (RelateAnnotation) Function() Function { return FunctionRelate }

// UnmarshalJSON decodes typed annotation child outcomes from the library's JSON.
func (a *Annotations) UnmarshalJSON(data []byte) error {
	var entries map[string]json.RawMessage
	if err := json.Unmarshal(data, &entries); err != nil {
		return err
	}
	a.entries = make(map[string]Annotation, len(entries))
	for name, raw := range entries {
		r, err := decodeRow(raw)
		if err != nil {
			return err
		}
		switch r.Function {
		case FunctionDecide:
			a.entries[name] = DecideAnnotation{Entry[bool, NoDetail]{r}}
		case FunctionChoose:
			a.entries[name] = ChooseAnnotation[string]{Entry[string, LabelsDetail]{r}}
		case FunctionTag:
			a.entries[name] = TagAnnotation[string]{Entry[[]string, LabelsDetail]{r}}
		case FunctionScore:
			a.entries[name] = ScoreAnnotation{Entry[float64, LevelsDetail]{r}}
		case FunctionFind:
			a.entries[name] = FindAnnotation{Entry[*Span, NoDetail]{r}}
		case FunctionRecognize:
			a.entries[name] = RecognizeAnnotation{Entry[[]Name, RecognizeDetail]{r}}
		case FunctionRelate:
			a.entries[name] = RelateAnnotation{Entry[[]Relation, PairsDetail]{r}}
		default:
			return fmt.Errorf("thinkthen: annotation entry %q has function %q", name, r.Function)
		}
	}
	return nil
}

// All visits each annotation in name order and stops when the caller breaks.
func (a Annotations) All() iter.Seq2[string, Annotation] {
	return func(yield func(string, Annotation) bool) {
		for _, name := range a.Names() {
			value, _ := a.Get(name)
			if !yield(name, value) {
				return
			}
		}
	}
}

// Equal compares the admitted result fields, excluding the caller's record.
func (e DecideAnnotation) Equal(other DecideAnnotation) bool { return e.Entry.Equal(other.Entry) }

// Equal compares the admitted result fields, excluding the caller's record.
func (e ChooseAnnotation[C]) Equal(other ChooseAnnotation[C]) bool { return e.Entry.Equal(other.Entry) }

// Equal compares the admitted result fields, excluding the caller's record.
func (e TagAnnotation[C]) Equal(other TagAnnotation[C]) bool { return e.Entry.Equal(other.Entry) }

// Equal compares the admitted result fields, excluding the caller's record.
func (e ScoreAnnotation) Equal(other ScoreAnnotation) bool { return e.Entry.Equal(other.Entry) }

// Equal compares the admitted result fields, excluding the caller's record.
func (e FindAnnotation) Equal(other FindAnnotation) bool { return e.Entry.Equal(other.Entry) }

// Equal compares the admitted result fields, excluding the caller's record.
func (e RecognizeAnnotation) Equal(other RecognizeAnnotation) bool { return e.Entry.Equal(other.Entry) }

// Equal compares the admitted result fields, excluding the caller's record.
func (e RelateAnnotation) Equal(other RelateAnnotation) bool { return e.Entry.Equal(other.Entry) }
