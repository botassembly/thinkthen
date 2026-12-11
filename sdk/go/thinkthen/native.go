package thinkthen

/*
#cgo linux LDFLAGS: -ldl
#include <stdlib.h>
#include "loader.h"
*/
import "C"

import (
	"encoding/json"
	"os"
	"path/filepath"
	"sync"
	"unsafe"
)

var loadMutex sync.Mutex
var nativeLoaded bool

// classes maps each code the loaded library knows to its class, from describe.
var classes map[Code]string

func loadNative() error {
	loadMutex.Lock()
	defer loadMutex.Unlock()
	if nativeLoaded {
		return nil
	}
	path := filepath.FromSlash(os.Getenv(C.THINKTHEN_LIBRARY_VARIABLE))
	if path != "" && !filepath.IsAbs(path) {
		return loadError(C.THINKTHEN_LIBRARY_PATH_MESSAGE, nil)
	}
	var name *C.char
	if path != "" || installedABI() == 0 {
		if path == "" {
			var err error
			if path, err = cachedLibrary(); err != nil {
				return loadError(err.Error(), err)
			}
		}
		name = C.CString(path)
		defer C.free(unsafe.Pointer(name))
	}
	// The header Go builds against names the interface it needs.
	if message := C.tt_load(name, C.THINKTHEN_ABI_VERSION); message != nil {
		if C.tt_load_failed() != 0 {
			return loadError("cannot load native engine "+path+": "+C.GoString(message), nil)
		}
		return &Error{code: C.THINKTHEN_ABI_ERROR_CODE, class: "setup", message: C.GoString(message)}
	}
	described, err := describe()
	if err != nil {
		return err
	}
	classes = described
	nativeLoaded = true
	return nil
}

// loadError reports a library that could not be opened; the core is not loaded to word it.
func loadError(message string, cause error) error {
	return &Error{code: "local.io", class: "setup", message: message, cause: cause}
}

// report runs an operation that gives one result, and returns that result.
func report(client *nativeClient, request []byte) (json.RawMessage, error) {
	call, err := openCall(client, request)
	if err != nil {
		return nil, err
	}
	defer call.free()
	result, _, err := call.next()
	return result, err
}

func describe() (map[Code]string, error) {
	result, err := report(nil, []byte(`{"operation":"describe"}`))
	var description struct {
		Codes []struct{ Code, Class string }
	}
	if err == nil {
		err = json.Unmarshal(result, &description)
	}
	if err != nil {
		return nil, err
	}
	known := make(map[Code]string, len(description.Codes))
	for _, code := range description.Codes {
		known[Code(code.Code)] = code.Class
	}
	return known, nil
}

func pointer(value []byte) *C.char { return (*C.char)(unsafe.Pointer(unsafe.SliceData(value))) }

// take copies and frees a buffer the library allocated.
func take(buffer *C.thinkthen_buffer) []byte {
	defer C.tt_buffer_free(buffer)
	return C.GoBytes(unsafe.Pointer(buffer.data), C.int(buffer.len))
}

// failure turns the library's error JSON into an *Error.
func failure(buffer *C.thinkthen_buffer) error {
	var wire errorWire
	if err := json.Unmarshal(take(buffer), &wire); err != nil {
		return err
	}
	return wire.error()
}

// layerError asks the library for the standard error a layer raises itself.
func layerError(code string, function Function) error {
	if err := loadNative(); err != nil {
		return err
	}
	request, _ := json.Marshal(map[string]string{"code": code, "language": "go", "function": string(function)})
	if function == "" {
		request, _ = json.Marshal(map[string]string{"code": code, "language": "go"})
	}
	var e C.thinkthen_buffer
	C.tt_error(pointer(request), C.size_t(len(request)), &e)
	return failure(&e)
}

// siteError asks the library for its own refusal of a case it also refuses:
// site is one schemas/layer-sites.json lists, and name the form entry's name,
// empty for a site that names none.
func siteError(code, site, name string) error {
	if err := loadNative(); err != nil {
		return err
	}
	fields := map[string]string{"code": code, "language": "go", "site": site}
	if name != "" {
		fields["name"] = name
	}
	request, _ := json.Marshal(fields)
	var e C.thinkthen_buffer
	C.tt_error(pointer(request), C.size_t(len(request)), &e)
	return failure(&e)
}

type nativeClient struct{ ptr *C.thinkthen_client }

func openClient(options []byte) (nativeClient, error) {
	if err := loadNative(); err != nil {
		return nativeClient{}, err
	}
	var ptr *C.thinkthen_client
	var e C.thinkthen_buffer
	if C.tt_client_open(pointer(options), C.size_t(len(options)), &ptr, &e) != C.THINKTHEN_OK {
		return nativeClient{}, failure(&e)
	}
	return nativeClient{ptr}, nil
}

func (c nativeClient) free() { C.tt_client_free(c.ptr) }

type nativeCall struct{ ptr *C.thinkthen_general }

func openCall(client *nativeClient, request []byte) (nativeCall, error) {
	var owner *C.thinkthen_client
	if client != nil {
		owner = client.ptr
	}
	var ptr *C.thinkthen_general
	var e C.thinkthen_buffer
	if C.tt_open(owner, pointer(request), C.size_t(len(request)), &ptr, &e) != C.THINKTHEN_OK {
		return nativeCall{}, failure(&e)
	}
	return nativeCall{ptr}, nil
}

// next returns one result, or nil with needsInput, or nil at the end.
func (c nativeCall) next() (result json.RawMessage, needsInput bool, err error) {
	var r, e C.thinkthen_buffer
	switch status := C.tt_next(c.ptr, &r, &e); {
	case status == C.THINKTHEN_OK:
		return take(&r), false, nil
	case status == C.THINKTHEN_NEEDS_INPUT:
		return nil, true, nil
	case status == C.THINKTHEN_END:
		return nil, false, nil
	default:
		return nil, false, failure(&e)
	}
}

func (c nativeCall) send(record []byte) error {
	var e C.thinkthen_buffer
	if C.tt_send(c.ptr, pointer(record), C.size_t(len(record)), &e) != C.THINKTHEN_OK {
		return failure(&e)
	}
	return nil
}

// settled counts the records, from the first, that no longer need holding.
func (c nativeCall) settled() uint64 { return uint64(C.tt_settled(c.ptr)) }
func (c nativeCall) end()            { C.tt_end_input(c.ptr) }
func (c nativeCall) cancel()         { C.tt_cancel(c.ptr) }
func (c nativeCall) free()           { C.tt_free(c.ptr) }

// rowText is the core's text for a row or an annotate entry, from its JSON.
func rowText(row json.RawMessage) string {
	if len(row) == 0 || loadNative() != nil {
		return ""
	}
	var out, e C.thinkthen_buffer
	C.tt_row_string(pointer(row), C.size_t(len(row)), &out, &e)
	C.tt_buffer_free(&e)
	return string(take(&out))
}

func (c nativeClient) usage() (Usage, error) {
	result, err := report(&c, []byte(`{"operation":"usage"}`))
	var usage Usage
	if err == nil {
		err = json.Unmarshal(result, &usage)
	}
	return usage, err
}

// savedToolbox is what the toolbox operation gives: each question as the
// library admitted it, and the JSON text that saves them all.
type savedToolbox struct {
	Questions map[string]json.RawMessage
	Saved     string
}

// toolboxOperation reads a toolbox from its saved text, or writes named questions, through the library.
func toolboxOperation(request map[string]any) (savedToolbox, error) {
	if err := loadNative(); err != nil {
		return savedToolbox{}, err
	}
	// Naming Go lets the library word a refusal's hint with Go's functions.
	request["operation"] = "toolbox"
	request["language"] = "go"
	data, err := json.Marshal(request)
	if err != nil {
		return savedToolbox{}, layerError("usage.question", "")
	}
	result, err := report(nil, data)
	var saved savedToolbox
	if err == nil {
		err = json.Unmarshal(result, &saved)
	}
	return saved, err
}
