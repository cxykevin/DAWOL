// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package shared

import "fmt"

// ProblemContentType is the media type defined by RFC 9457 for problem
// details responses.
const ProblemContentType = "application/problem+json"

// FieldError describes one invalid field inside a Problem.
type FieldError struct {
	Field  string `json:"field"`
	Code   string `json:"code,omitempty"`
	Detail string `json:"detail,omitempty"`
}

// Problem is an RFC 9457 problem details object. Clients match on the stable
// Code field, not on Title or Detail.
type Problem struct {
	Type      string       `json:"type"`
	Title     string       `json:"title"`
	Status    int          `json:"status"`
	Code      string       `json:"code,omitempty"`
	Detail    string       `json:"detail,omitempty"`
	Instance  string       `json:"instance,omitempty"`
	RequestID string       `json:"requestId,omitempty"`
	Retryable bool         `json:"retryable,omitempty"`
	Errors    []FieldError `json:"errors,omitempty"`
}

// NewProblem builds a problem details value with an about:blank type.
func NewProblem(status int, code, title, detail string) Problem {
	return Problem{
		Type:   "about:blank",
		Title:  title,
		Status: status,
		Code:   code,
		Detail: detail,
	}
}

// WithRequestID returns a copy of p carrying the given request identifier.
func (p Problem) WithRequestID(requestID string) Problem {
	p.RequestID = requestID
	return p
}

// Error lets a Problem be used as an error value.
func (p Problem) Error() string {
	if p.Code != "" {
		return fmt.Sprintf("%s: %s (%d)", p.Code, p.Title, p.Status)
	}
	return fmt.Sprintf("%s (%d)", p.Title, p.Status)
}
