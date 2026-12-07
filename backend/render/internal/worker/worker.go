// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Package worker implements the render job state machine:
//
//	queued -> running -> done
//	   |         |  \-> failed
//	   |         \----> cancelled
//	   \--------------> cancelled
//
// Applying the current state again is a successful no-op, so retried or
// duplicated transition requests are idempotent.
package worker

import (
	"errors"
	"fmt"
	"sort"
	"sync"
	"time"
)

// State is the lifecycle state of a render job.
type State string

const (
	StateQueued    State = "queued"
	StateRunning   State = "running"
	StateDone      State = "done"
	StateFailed    State = "failed"
	StateCancelled State = "cancelled"
)

// Valid reports whether s is one of the defined states.
func (s State) Valid() bool {
	switch s {
	case StateQueued, StateRunning, StateDone, StateFailed, StateCancelled:
		return true
	default:
		return false
	}
}

// Terminal reports whether no further transition is allowed except repeating
// the same state.
func (s State) Terminal() bool {
	return s == StateDone || s == StateFailed || s == StateCancelled
}

var (
	// ErrUnknownJob is returned when a job id is not registered.
	ErrUnknownJob = errors.New("worker: unknown job")
	// ErrJobExists is returned by Create for a duplicate id.
	ErrJobExists = errors.New("worker: job already exists")
	// ErrInvalidID is returned by Create for an empty id.
	ErrInvalidID = errors.New("worker: invalid job id")
	// ErrInvalidTransition is returned for a state change the machine forbids.
	ErrInvalidTransition = errors.New("worker: invalid state transition")
)

// TransitionError describes a rejected state change.
type TransitionError struct {
	From State
	To   State
}

func (e *TransitionError) Error() string {
	return fmt.Sprintf("worker: cannot transition from %q to %q", e.From, e.To)
}

// Is lets errors.Is(err, ErrInvalidTransition) succeed.
func (e *TransitionError) Is(target error) bool { return target == ErrInvalidTransition }

var allowedTransitions = map[State][]State{
	StateQueued:    {StateRunning, StateCancelled},
	StateRunning:   {StateDone, StateFailed, StateCancelled},
	StateDone:      nil,
	StateFailed:    nil,
	StateCancelled: nil,
}

// CanTransition reports whether from -> to is allowed. Repeating the current
// state is always allowed (idempotency).
func CanTransition(from, to State) bool {
	if !from.Valid() || !to.Valid() {
		return false
	}
	if from == to {
		return true
	}
	for _, candidate := range allowedTransitions[from] {
		if candidate == to {
			return true
		}
	}
	return false
}

// Job is a snapshot of one render job.
type Job struct {
	ID        string    `json:"id"`
	State     State     `json:"state"`
	CreatedAt time.Time `json:"createdAt"`
	UpdatedAt time.Time `json:"updatedAt"`
}

// Manager owns the in-memory set of jobs.
type Manager struct {
	mu   sync.Mutex
	jobs map[string]*Job
	now  func() time.Time
}

// NewManager returns an empty manager.
func NewManager() *Manager {
	return &Manager{
		jobs: make(map[string]*Job),
		now:  time.Now,
	}
}

// Create registers a new job in the queued state.
func (m *Manager) Create(id string) (Job, error) {
	if id == "" {
		return Job{}, ErrInvalidID
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	m.initLocked()

	if _, ok := m.jobs[id]; ok {
		return Job{}, fmt.Errorf("%w: %q", ErrJobExists, id)
	}
	now := m.now().UTC()
	job := &Job{ID: id, State: StateQueued, CreatedAt: now, UpdatedAt: now}
	m.jobs[id] = job
	return *job, nil
}

// Get returns a snapshot of a job.
func (m *Manager) Get(id string) (Job, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.initLocked()

	job, ok := m.jobs[id]
	if !ok {
		return Job{}, false
	}
	return *job, true
}

// List returns snapshots of all jobs ordered by id.
func (m *Manager) List() []Job {
	m.mu.Lock()
	defer m.mu.Unlock()

	jobs := make([]Job, 0, len(m.jobs))
	for _, job := range m.jobs {
		jobs = append(jobs, *job)
	}
	sort.Slice(jobs, func(i, j int) bool { return jobs[i].ID < jobs[j].ID })
	return jobs
}

// Len returns the number of registered jobs.
func (m *Manager) Len() int {
	m.mu.Lock()
	defer m.mu.Unlock()
	return len(m.jobs)
}

// initLocked makes the zero Manager usable. The caller must hold m.mu.
func (m *Manager) initLocked() {
	if m.jobs == nil {
		m.jobs = make(map[string]*Job)
	}
	if m.now == nil {
		m.now = time.Now
	}
}

// Transition moves a job to to. Repeating the current state succeeds without
// changing the job. A forbidden transition returns the current job together
// with a TransitionError.
func (m *Manager) Transition(id string, to State) (Job, error) {
	m.mu.Lock()
	defer m.mu.Unlock()

	job, ok := m.jobs[id]
	if !ok {
		return Job{}, fmt.Errorf("%w: %q", ErrUnknownJob, id)
	}
	if job.State == to {
		return *job, nil
	}
	if !CanTransition(job.State, to) {
		return *job, &TransitionError{From: job.State, To: to}
	}
	job.State = to
	job.UpdatedAt = m.now().UTC()
	return *job, nil
}
