//go:build cgo

package thinkthen

import (
	"encoding/json"
	"errors"
)

// Code is the library's stable error code, such as "usage.closed". Match one with
// errors.Is(err, tt.Code("usage.closed")).
type Code string

// String returns the code.
func (c Code) String() string { return string(c) }

// Error returns the code, so a Code can be an errors.Is target.
func (c Code) Error() string { return string(c) }

// The six classes of error. Every *Error matches exactly one through errors.Is.
var (
	// ErrUsage matches the caller's mistake: fix the question, the arguments or the input.
	ErrUsage = errors.New("thinkthen: usage")
	// ErrSetup matches a set-up problem: the key, the library or the local machine.
	ErrSetup = errors.New("thinkthen: setup")
	// ErrBackend matches a backend that failed, refused or answered badly.
	ErrBackend = errors.New("thinkthen: backend")
	// ErrRecord matches one record that failed while the others still have results.
	ErrRecord = errors.New("thinkthen: record")
	// ErrCancelled matches a call that was cancelled.
	ErrCancelled = errors.New("thinkthen: cancelled")
	// ErrInternal matches a fault in ThinkThen.
	ErrInternal = errors.New("thinkthen: internal")
)

var classErrors = map[string]error{"usage": ErrUsage, "setup": ErrSetup, "backend": ErrBackend, "record": ErrRecord, "cancelled": ErrCancelled, "internal": ErrInternal}

// ErrUnsure matches an outcome for which the engine is not sure.
var ErrUnsure = errors.New("thinkthen: unsure")

// ErrClosed matches a call on a closed client.
var ErrClosed = errors.New("thinkthen: closed")

// ErrNoAnswer matches uncertainty and failures read from results.
var ErrNoAnswer = errors.New("thinkthen: no answer")

// Error is an error from the library: its code, class, message, cause and optional HTTP status.
type Error struct {
	code       Code
	class      string
	message    string
	cause      error
	httpStatus int
	noAnswer   bool
	closed     bool
	failed     []json.RawMessage
}

// errorWire is an error as the library writes it.
type errorWire struct {
	Code       Code
	Class      string
	Message    string
	HTTPStatus int `json:"http_status"`
	Failed     []json.RawMessage
}

func (w errorWire) error() *Error {
	if w.Class == "" {
		// A failed row's error names its code; describe gave each code's class.
		w.Class = classes[w.Code]
	}
	return &Error{code: w.Code, class: w.Class, message: w.Message, httpStatus: w.HTTPStatus, failed: w.Failed}
}

// Code returns the stable error code; a library that failed to load gives local.io.
func (e *Error) Code() Code { return e.code }

// Error returns the library's message.
func (e *Error) Error() string {
	if e == nil {
		return ""
	}
	return e.message
}

// Unwrap returns the underlying cause.
func (e *Error) Unwrap() error { return e.cause }

// HTTPStatus returns the backend HTTP status when present.
func (e *Error) HTTPStatus() (int, bool) { return e.httpStatus, e.httpStatus != 0 }

// Is matches the error's class, its exact code, ErrClosed, or ErrNoAnswer for a result's failure.
func (e *Error) Is(target error) bool {
	switch target {
	case ErrNoAnswer:
		return e.noAnswer
	case ErrClosed:
		return e.closed
	}
	if code, ok := target.(Code); ok {
		return e.code == code
	}
	return classErrors[e.class] == target
}

// UnsureError reports an uncertain result's probability.
type UnsureError struct{ Probability float64 }

func (e *UnsureError) Error() string        { return "thinkthen: unsure" }
func (e *UnsureError) Is(target error) bool { return target == ErrUnsure || target == ErrNoAnswer }
