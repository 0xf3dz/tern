package tern

import (
	"bytes"
	"testing"
)

// badValues are parameter values that would break the framing.
var badValues = []string{
	"image/png\x1b\\\x1b]52;c;ZGF0YQ==\x07",
	"text/plain; charset=utf-8",
	"a;b",
	"a b",
	"a\nb",
	"a\x7f",
	"é",
}

func TestEncodeRefusesBytesThatBreakTheFraming(t *testing.T) {
	for _, v := range badValues {
		if out, err := Encode("b", []Param{{"mime", v}}, nil, 100, "1"); err == nil {
			t.Errorf("value %q: %q", v, out)
		}
		if out, _, err := EncodeBlob([]byte("hi"), v, 100, "1"); err == nil {
			t.Errorf("mime %q: %q", v, out)
		}
		if out, err := Encode(v, nil, nil, 100, "1"); err == nil {
			t.Errorf("verb %q: %q", v, out)
		}
		if out, err := Encode("f", nil, []byte("0123456789"), 5, v); err == nil {
			t.Errorf("chunk %q: %q", v, out)
		}
	}
	for _, k := range []string{"", "a=b", "a.b", "a\x1b"} {
		if out, err := Encode("b", []Param{{k, "v"}}, nil, 100, "1"); err == nil {
			t.Errorf("key %q: %q", k, out)
		}
	}
	if out, err := Encode("", nil, nil, 100, "1"); err == nil {
		t.Errorf("empty verb: %q", out)
	}
}

func TestEncodedParametersAreReadBack(t *testing.T) {
	params := []Param{{"mime", "image/svg+xml"}, {"x-1_Y", "a=b"}, {"empty", ""}}
	out, err := Encode("b", params, []byte("aGk="), 100, "1")
	if err != nil {
		t.Fatal(err)
	}
	inner := bytes.TrimSuffix(bytes.TrimPrefix(out, []byte("\x1b_tsp;")), []byte("\x1b\\"))
	m, ok := SplitMessage(inner)
	if !ok || m.Verb != "b" || string(m.Body) != "aGk=" || len(m.Params) != len(params) {
		t.Fatalf("%v %v", ok, m)
	}
	for i, p := range params {
		if m.Params[i] != p {
			t.Errorf("parameter %d: %v, want %v", i, m.Params[i], p)
		}
	}
}

func TestRefusedBlobIsNotSent(t *testing.T) {
	ft, opts := newTerm(t)
	s := connect(t, ft, opts)
	if _, err := s.Blob([]byte("hello"), "text/plain; charset=utf-8"); err == nil {
		t.Fatal("no error")
	}
	ft.quiet()
	if _, err := s.Blob([]byte("hello"), "text/plain"); err != nil {
		t.Fatal(err)
	}
	if m := <-ft.msgs; m.verb != VerbBlob || m.body != "aGVsbG8=" {
		t.Fatalf("blob %v", m)
	}
}
