//go:build cgo

package thinkthen

import (
	"context"
	"encoding/json"
	"errors"
	"iter"
	"reflect"
	"unicode/utf8"
)

// request writes an ask request for q; records follow one at a time. A filter
// asks for its failed rows too, each where it falls, so every record before a
// row is settled.
func request(q question, filter bool) ([]byte, error) {
	fields, err := q.questionJSON()
	if err != nil {
		return nil, err
	}
	request := map[string]any{"operation": "ask", "question": fields}
	if q.name != "" {
		request["name"] = q.name
	}
	if filter {
		request["kept_and_failed"] = true
	}
	return questionRequest(request)
}

// questionRequest writes a request that holds questions. JSON cannot carry an
// infinite or NaN threshold, so Go names that site and the core refuses it.
func questionRequest(request map[string]any) ([]byte, error) {
	data, err := json.Marshal(request)
	var unsupported *json.UnsupportedValueError
	if errors.As(err, &unsupported) {
		return nil, siteError("usage.threshold", "nonfinite_threshold", "")
	}
	if err != nil {
		return nil, layerError("usage.question", "")
	}
	return data, nil
}

// notUTF8 is a record the library fails in its own row as record.invalid.
var notUTF8 = []byte{0xff}

// recordJSON writes one record as the library reads it: a string is text, nil is
// missing, and json.RawMessage is sent as it is.
func recordJSON[T any](value T) ([]byte, error) {
	switch v := any(value).(type) {
	case nil:
		return []byte("null"), nil
	case json.RawMessage:
		if v == nil {
			return []byte("null"), nil
		}
		return v, nil
	case string:
		if !utf8.ValidString(v) {
			return notUTF8, nil
		}
	}
	data, err := json.Marshal(value)
	if err != nil {
		return notUTF8, err
	}
	return data, nil
}

// streamRows runs q over input and pairs each row with its record. It holds each
// record it sent by position until the call's settled count passes it. A
// filter keeps its failed rows' records for the error and shows only kept rows.
func streamRows[T, A, D any](c *Client, ctx context.Context, q question, filter bool, input iter.Seq[T]) iter.Seq2[Row[T, A, D], error] {
	return func(yield func(Row[T, A, D], error) bool) {
		var zero Row[T, A, D]
		if input == nil {
			yield(zero, layerError("usage.argument", ""))
			return
		}
		data, err := request(q, filter)
		if err != nil {
			yield(zero, err)
			return
		}
		type pending struct {
			item  T
			cause error
		}
		held, failed := make(map[uint64]pending), make(map[uint64]pending)
		var position, settled, freed uint64
		drop := func() {
			for ; freed < settled; freed++ {
				delete(held, freed+1)
			}
		}
		records := func(send func([]byte) bool) {
			for item := range input {
				position++
				record, err := recordJSON(item)
				held[position] = pending{item, err}
				if !send(record) {
					return
				}
				drop()
			}
		}
		take := func(raw json.RawMessage, from map[uint64]pending) (Row[T, A, D], error) {
			r, err := decodeRow(raw)
			record := from[r.Position]
			delete(from, r.Position)
			r.cause = record.cause
			return Row[T, A, D]{Entry[A, D]{r}, record.item}, err
		}
		for raw, err := range c.drive(ctx, data, records, &settled) {
			if err != nil {
				yield(zero, keptFailures(err, func(raw json.RawMessage) (Row[T, A, D], error) { return take(raw, failed) }))
				return
			}
			row, err := take(raw, held)
			drop()
			if filter && row.IsFailed() {
				failed[row.row.Position] = pending{row.item, row.row.cause}
				continue
			}
			if !yield(row, err) {
				return
			}
		}
	}
}

// keptFailure is a filter's error with its failed rows, each with its record.
type keptFailure[T, A, D any] struct {
	native *Error
	rows   []Row[T, A, D]
}

func (k *keptFailure[T, A, D]) Error() string { return k.native.Error() }

func keptFailures[T, A, D any](err error, pair func(json.RawMessage) (Row[T, A, D], error)) error {
	native, ok := err.(*Error)
	if !ok || len(native.failed) == 0 {
		return err
	}
	failure := &keptFailure[T, A, D]{native: native}
	for _, raw := range native.failed {
		row, err := pair(raw)
		if err != nil {
			return err
		}
		failure.rows = append(failure.rows, row)
	}
	return failure
}

func (c *Client) DecideAll[T any](ctx context.Context, q DecideQuestion, input iter.Seq[T]) iter.Seq2[DecideRow[T], error] {
	return streamRows[T, bool, NoDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Decide[T any](ctx context.Context, q DecideQuestion, item T) (DecideRow[T], error) {
	return one[T, bool, NoDetail](c, ctx, FunctionDecide, snapshot(q), item)
}
func (c *Client) ChooseAll[T any, C ~string](ctx context.Context, q ChooseQuestion[C], input iter.Seq[T]) iter.Seq2[ChooseRow[C, T], error] {
	return streamRows[T, C, LabelsDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Choose[T any, C ~string](ctx context.Context, q ChooseQuestion[C], item T) (ChooseRow[C, T], error) {
	return one[T, C, LabelsDetail](c, ctx, FunctionChoose, snapshot(q), item)
}
func (c *Client) TagAll[T any, C ~string](ctx context.Context, q TagQuestion[C], input iter.Seq[T]) iter.Seq2[TagRow[C, T], error] {
	return streamRows[T, []C, LabelsDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Tag[T any, C ~string](ctx context.Context, q TagQuestion[C], item T) (TagRow[C, T], error) {
	return one[T, []C, LabelsDetail](c, ctx, FunctionTag, snapshot(q), item)
}
func (c *Client) ScoreAll[T any, C ~string](ctx context.Context, q ScoreQuestion[C], input iter.Seq[T]) iter.Seq2[ScoreRow[T], error] {
	return streamRows[T, float64, LevelsDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Score[T any, C ~string](ctx context.Context, q ScoreQuestion[C], item T) (ScoreRow[T], error) {
	return one[T, float64, LevelsDetail](c, ctx, FunctionScore, snapshot(q), item)
}
func (c *Client) Rank[T any, C ~string](ctx context.Context, q RankQuestion[C], input iter.Seq[T]) iter.Seq2[RankRow[T], error] {
	return streamRows[T, int, LevelsDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) FindAll[T any](ctx context.Context, q FindQuestion, input iter.Seq[T]) iter.Seq2[FindRow[T], error] {
	return streamRows[T, *Span, NoDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Find[T any](ctx context.Context, q FindQuestion, item T) (FindRow[T], error) {
	return one[T, *Span, NoDetail](c, ctx, FunctionFind, snapshot(q), item)
}
func (c *Client) RecognizeAll[T any](ctx context.Context, q RecognizeQuestion, input iter.Seq[T]) iter.Seq2[RecognizeRow[T], error] {
	return streamRows[T, []Name, RecognizeDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Recognize[T any](ctx context.Context, q RecognizeQuestion, item T) (RecognizeRow[T], error) {
	return one[T, []Name, RecognizeDetail](c, ctx, FunctionRecognize, snapshot(q), item)
}
func (c *Client) RelateAll[T any](ctx context.Context, q RelateQuestion, input iter.Seq[T]) iter.Seq2[RelateRow[T], error] {
	return streamRows[T, []Relation, PairsDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Relate[T any](ctx context.Context, q RelateQuestion, item T) (RelateRow[T], error) {
	return one[T, []Relation, PairsDetail](c, ctx, FunctionRelate, snapshot(q), item)
}
func (c *Client) AnnotateAll[T any](ctx context.Context, q AnnotateQuestion, input iter.Seq[T]) iter.Seq2[AnnotateRow[T], error] {
	return streamRows[T, Annotations, NoDetail](c, ctx, snapshot(q), false, input)
}
func (c *Client) Annotate[T any](ctx context.Context, q AnnotateQuestion, item T) (AnnotateRow[T], error) {
	return one[T, Annotations, NoDetail](c, ctx, FunctionAnnotate, snapshot(q), item)
}

// FilterError is the one error a filter ends with when records failed, after every
// kept record. Rows holds each failed result with its record.
type FilterError[T any] struct {
	Rows []DecideRow[T]
	err  *Error
}

// Error returns the library's message, which counts the failed records.
func (e *FilterError[T]) Error() string { return e.err.Error() }

// Unwrap returns the library's error and each failed row's error.
func (e *FilterError[T]) Unwrap() []error {
	result := []error{e.err}
	for _, row := range e.Rows {
		result = append(result, row.Err())
	}
	return result
}

// Filter yields the records the question keeps, in input order.
func (c *Client) Filter[T any](ctx context.Context, q FilterQuestion, input iter.Seq[T]) iter.Seq2[T, error] {
	return func(yield func(T, error) bool) {
		var zero T
		for row, err := range streamRows[T, bool, NoDetail](c, ctx, snapshot(q), true, input) {
			if failure, ok := err.(*keptFailure[T, bool, NoDetail]); ok {
				err = &FilterError[T]{Rows: failure.rows, err: failure.native}
			}
			if err != nil {
				yield(zero, err)
				return
			}
			if !yield(row.Item(), nil) {
				return
			}
		}
	}
}

// one runs q over one record. A collection is not one record.
func one[T, A, D any](c *Client, ctx context.Context, function Function, q question, item T) (Row[T, A, D], error) {
	switch any(item).(type) {
	case nil, json.RawMessage:
	default:
		if kind := reflect.TypeOf(item).Kind(); kind == reflect.Slice || kind == reflect.Array {
			return Row[T, A, D]{}, layerError("usage.record-kind", function)
		}
	}
	var result Row[T, A, D]
	var failure error
	for row, err := range streamRows[T, A, D](c, ctx, q, false, func(yield func(T) bool) { yield(item) }) {
		if err != nil {
			failure = err
		} else {
			result = row
		}
	}
	if failure == nil {
		failure = result.Err()
	}
	return result, failure
}
