package consumer

import (
	"errors"
	"testing"

	tt "github.com/botassembly/thinkthen/sdk/go/thinkthen"
)

// Feature: a code the library puts in the set-up class matches ErrSetup, and no other class.
func TestASetupCodeMatchesErrSetup(t *testing.T) {
	t.Setenv("THINKTHEN_API_KEY", "")
	t.Setenv("OPENAI_API_KEY", "")
	_, err := tt.New(tt.Config{Backend: tt.OpenAI})
	if !errors.Is(err, tt.ErrSetup) || !errors.Is(err, tt.Code("usage.key-missing")) || errors.Is(err, tt.ErrUsage) {
		t.Fatalf("a missing key is a set-up problem: %v", err)
	}
}
