//go:build cgo

package thinkthen

import (
	"bytes"
	"encoding/json"
	"reflect"
	"strconv"
)

// RecordID preserves a string or integer record identifier without rounding.
type RecordID struct{ raw string }

// String formats the original identifier for display.
func (id RecordID) String() string {
	if value, ok := id.StringValue(); ok {
		return value
	}
	return id.raw
}

// GoString formats the identifier without exposing its internal storage.
func (id RecordID) GoString() string { return "thinkthen.RecordID(" + id.raw + ")" }

// StringValue returns the identifier if it is a string.
func (id RecordID) StringValue() (string, bool) {
	var s string
	e := json.Unmarshal([]byte(id.raw), &s)
	return s, e == nil
}

// IntegerValue returns the identifier if it fits a signed 64-bit integer.
func (id RecordID) IntegerValue() (int64, bool) {
	n, e := strconv.ParseInt(id.raw, 10, 64)
	return n, e == nil
}

// UnsignedValue returns the identifier if it fits an unsigned 64-bit integer.
func (id RecordID) UnsignedValue() (uint64, bool) {
	n, e := strconv.ParseUint(id.raw, 10, 64)
	return n, e == nil
}

// Status says whether an outcome is answered, unsure, or failed.
type Status string

const (
	// Answered means the outcome has an answer.
	Answered Status = "answered"
	// Unsure means the engine did not select a definite answer.
	Unsure Status = "unsure"
	// Failed means the record carries an error.
	Failed Status = "failed"
)

// String returns the status's name.
func (s Status) String() string { return string(s) }

// wireRow is one row as the library writes it, offsets counted in UTF-8 bytes.
// Saved is the library's form of the row to save, with character offsets, when
// those differ from the bytes.
type wireRow struct {
	ID          json.RawMessage `json:"id"`
	Function    Function
	Status      Status
	Position    uint64
	Answer      json.RawMessage
	Probability *float64
	Detail      json.RawMessage
	Source      json.RawMessage
	Error       *errorWire
	Saved       json.RawMessage
	raw         json.RawMessage
	cause       error
}

func decodeRow(data json.RawMessage) (wireRow, error) {
	var row wireRow
	err := json.Unmarshal(data, &row)
	row.raw = data
	return row, err
}

func (r wireRow) failure() *Error {
	if r.Error == nil {
		return nil
	}
	failure := r.Error.error()
	failure.noAnswer = true
	failure.cause = r.cause
	return failure
}

// Entry holds a typed answer, status, probability, detail, and failure.
type Entry[A, D any] struct{ row wireRow }

// String is the core's text for the row: its answer, unsure, or failed and the reason.
func (e Entry[A, D]) String() string { return rowText(e.row.raw) }

// GoString provides the same concise representation as String.
func (e Entry[A, D]) GoString() string { return e.String() }

// MarshalJSON saves the row in the library's saved form, with character offsets.
func (e Entry[A, D]) MarshalJSON() ([]byte, error) {
	if len(e.row.raw) == 0 {
		return []byte("null"), nil
	}
	if len(e.row.Saved) > 0 {
		return append([]byte(nil), e.row.Saved...), nil
	}
	return append([]byte(nil), e.row.raw...), nil
}

// Status returns answered, unsure, or failed.
func (e Entry[A, D]) Status() Status { return e.row.Status }

// Answer returns the typed answer, ErrUnsure, or the record's failure.
func (e Entry[A, D]) Answer() (A, error) {
	var value A
	switch e.Status() {
	case Answered:
		err := decodeAnswer(e.row.Answer, &value)
		if annotations, ok := any(&value).(*Annotations); ok {
			annotations.row = e.row.raw
		}
		return value, err
	case Unsure:
		probability, _ := e.Probability()
		return value, &UnsureError{Probability: probability}
	}
	return value, e.Err()
}

// Answer unwraps a single-record call and returns its answer or error.
func Answer[A any](row interface{ Answer() (A, error) }, err error) (A, error) {
	if err != nil {
		var zero A
		return zero, err
	}
	return row.Answer()
}

// Probability returns the probability and whether it is present. For decide and filter it is the probability of yes.
func (e Entry[A, D]) Probability() (float64, bool) {
	if e.row.Probability == nil {
		return 0, false
	}
	return *e.row.Probability, true
}

// Detail returns an independent typed detail value when present.
func (e Entry[A, D]) Detail() (D, bool) {
	var value D
	if len(e.row.Detail) == 0 {
		return value, false
	}
	_ = json.Unmarshal(e.row.Detail, &value)
	return value, true
}

// Err returns the row failure, or nil when the row did not fail.
func (e Entry[A, D]) Err() error {
	if failure := e.row.failure(); failure != nil {
		return failure
	}
	return nil
}

// Row adds input position, identifier and source metadata to a typed entry.
type Row[T, A, D any] struct {
	Entry[A, D]
	item T
}

// Position returns the one-based input position.
func (r Row[T, A, D]) Position() int { return int(r.row.Position) }

// ID returns the original identifier when present.
func (r Row[T, A, D]) ID() (RecordID, bool) {
	present := len(r.row.ID) > 0 && string(r.row.ID) != "null"
	return RecordID{string(r.row.ID)}, present
}

// Source returns the question and backend metadata.
func (r Row[T, A, D]) Source() Source {
	var value Source
	_ = json.Unmarshal(r.row.Source, &value)
	return value
}

// Item returns the caller's own input record.
func (r Row[T, A, D]) Item() T { return r.item }

// Equal compares the results, excluding the caller's record.
func (r Row[T, A, D]) Equal(other Row[T, A, D]) bool { return r.Entry.Equal(other.Entry) }

// Equal compares the results as the library wrote them.
func (e Entry[A, D]) Equal(other Entry[A, D]) bool {
	a, b := e.row, other.row
	return a.Function == b.Function && a.Status == b.Status && bytes.Equal(a.Answer, b.Answer) && bytes.Equal(a.Detail, b.Detail) && bytes.Equal(a.Source, b.Source) && bytes.Equal(a.ID, b.ID) && a.Position == b.Position && reflect.DeepEqual(a.Probability, b.Probability) && reflect.DeepEqual(a.Error, b.Error)
}
func (e Entry[A, D]) IsAnswered() bool { return e.Status() == Answered }
func (e Entry[A, D]) IsUnsure() bool   { return e.Status() == Unsure }
func (e Entry[A, D]) IsFailed() bool   { return e.Status() == Failed }
func (e Entry[A, D]) failed() error {
	if err := e.Err(); err != nil {
		return err
	}
	if e.row.Function == FunctionAnnotate && e.IsAnswered() {
		var a Annotations
		if err := json.Unmarshal(e.row.Answer, &a); err != nil {
			return err
		}
		for _, name := range a.Names() {
			if v, ok := a.entries[name].(interface{ failed() error }); ok {
				if err := v.failed(); err != nil {
					return err
				}
			}
		}
	}
	return nil
}
func ErrIfFailed[R interface{ failed() error }](row R, err error) (R, error) {
	if err != nil {
		return row, err
	}
	return row, row.failed()
}

// DecideRow is a decide result carrying its original record.
type DecideRow[T any] = Row[T, bool, NoDetail]

// ChooseRow is a choose result carrying its original record.
type ChooseRow[C ~string, T any] = Row[T, C, LabelsDetail]

// TagRow is a tag result carrying its original record.
type TagRow[C ~string, T any] = Row[T, []C, LabelsDetail]

// ScoreRow is a score result carrying its original record.
type ScoreRow[T any] = Row[T, float64, LevelsDetail]

// RankRow is a rank result carrying its original record.
type RankRow[T any] = Row[T, int, LevelsDetail]

// FindRow is a find result carrying its original record.
type FindRow[T any] = Row[T, *Span, NoDetail]

// RecognizeRow is a recognize result carrying its original record.
type RecognizeRow[T any] = Row[T, []Name, RecognizeDetail]

// RelateRow is a relate result carrying its original record.
type RelateRow[T any] = Row[T, []Relation, PairsDetail]

// AnnotateRow is a annotate result carrying its original record.
type AnnotateRow[T any] = Row[T, Annotations, NoDetail]
