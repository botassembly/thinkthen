//go:build cgo

// Package thinkthen provides typed semantic judgments through the native engine.
package thinkthen

import (
	"fmt"
	"io"
	"iter"
	"time"
)

// Backend names a backend: a built-in one or one named in the configuration file.
type Backend string

const (
	// SystemOne selects the System One backend.
	SystemOne Backend = "systemone"
	// OpenAI selects the OpenAI backend.
	OpenAI Backend = "openai"
	// Stub selects deterministic offline test answers.
	Stub Backend = "stub"
)

// String returns the backend's name.
func (b Backend) String() string { return string(b) }

// Config selects a backend and the engine settings; its zero value uses engine defaults.
type Config struct {
	// Backend selects the engine backend; empty lets the library choose it.
	Backend Backend
	// Model overrides the selected backend's model.
	Model string
	// URL overrides the selected backend's address.
	URL string
	// APIKey overrides the selected backend's environment credential.
	APIKey Key `json:"-"`
	// Batch sets records per request; zero uses the engine default.
	Batch int
	// MaxRequests limits all sends by this client; nil is unlimited and pointer-to-zero forbids sends.
	MaxRequests *uint64
	// Retry overrides the engine retry settings when non-nil.
	Retry *Retry
}

// Retry sets the retry budget and timeouts; durations must be whole milliseconds.
type Retry struct {
	// MaxRetries limits retries after the first attempt.
	MaxRetries int
	// InitialBackoff sets the delay before the first retry.
	InitialBackoff time.Duration
	// AttemptTimeout bounds one backend attempt.
	AttemptTimeout time.Duration
}

// settings writes the configuration as the library reads it; the library checks every value.
func (cfg Config) settings() map[string]any {
	milliseconds := func(d time.Duration) float64 { return float64(d) / float64(time.Millisecond) }
	settings := map[string]any{}
	for name, value := range map[string]string{"backend": string(cfg.Backend), "model": cfg.Model, "url": cfg.URL} {
		if value != "" {
			settings[name] = value
		}
	}
	if cfg.APIKey.present {
		settings["api_key"] = cfg.APIKey.secret
	}
	if cfg.Batch != 0 {
		settings["batch"] = cfg.Batch
	}
	if cfg.MaxRequests != nil {
		settings["max_requests"] = *cfg.MaxRequests
	}
	if r := cfg.Retry; r != nil {
		retry := map[string]any{"max_retries": r.MaxRetries}
		if r.InitialBackoff != 0 {
			retry["initial_backoff_ms"] = milliseconds(r.InitialBackoff)
		}
		if r.AttemptTimeout != 0 {
			retry["attempt_timeout_ms"] = milliseconds(r.AttemptTimeout)
		}
		settings["retry"] = retry
	}
	return settings
}

// Key holds a credential that remains redacted when formatted or encoded.
type Key struct {
	secret  string
	present bool
}

// APIKey wraps a credential so formatting and JSON never expose it.
func APIKey(value string) Key { return Key{secret: value, present: true} }

// String returns a readable representation.
func (Key) String() string { return "[redacted]" }

// GoString returns a concise Go representation.
func (Key) GoString() string { return "[redacted]" }

// Format prints a redacted key for every formatting verb.
func (Key) Format(s fmt.State, _ rune) { _, _ = io.WriteString(s, "[redacted]") }

// MarshalJSON encodes the public JSON representation.
func (Key) MarshalJSON() ([]byte, error) { return []byte(`"[redacted]"`), nil }

// MarshalText encodes the redacted key.
func (Key) MarshalText() ([]byte, error) { return []byte("[redacted]"), nil }

// Collect consumes a sequence until its first error, retaining preceding rows.
func Collect[R any](sequence iter.Seq2[R, error]) ([]R, error) {
	var rows []R
	for row, err := range sequence {
		if err != nil {
			return rows, err
		}
		rows = append(rows, row)
	}
	return rows, nil
}
