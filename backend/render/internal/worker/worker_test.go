// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package worker_test

import (
	"errors"
	"sync"
	"testing"

	"github.com/cxykevin/dawol/backend/render/internal/worker"
)

func TestHappyPathAndIdempotency(t *testing.T) {
	m := worker.NewManager()

	job, err := m.Create("job-1")
	if err != nil {
		t.Fatalf("Create: %v", err)
	}
	if job.State != worker.StateQueued {
		t.Fatalf("initial state = %q, want queued", job.State)
	}

	steps := []worker.State{worker.StateRunning, worker.StateDone}
	for _, want := range steps {
		got, err := m.Transition("job-1", want)
		if err != nil {
			t.Fatalf("transition to %q: %v", want, err)
		}
		if got.State != want {
			t.Fatalf("state = %q, want %q", got.State, want)
		}
	}

	before, ok := m.Get("job-1")
	if !ok {
		t.Fatal("job missing")
	}

	// Repeating the current state must be a successful no-op, including after
	// the machine reached a terminal state.
	again, err := m.Transition("job-1", worker.StateDone)
	if err != nil {
		t.Fatalf("idempotent transition: %v", err)
	}
	if again.State != worker.StateDone {
		t.Fatalf("state = %q, want done", again.State)
	}
	if !again.UpdatedAt.Equal(before.UpdatedAt) {
		t.Fatalf("idempotent transition changed UpdatedAt: %v -> %v", before.UpdatedAt, again.UpdatedAt)
	}
}

func TestCancelAndFailTransitions(t *testing.T) {
	cases := []struct {
		name  string
		setup []worker.State
		final worker.State
	}{
		{name: "cancel queued", final: worker.StateCancelled},
		{name: "cancel running", setup: []worker.State{worker.StateRunning}, final: worker.StateCancelled},
		{name: "fail running", setup: []worker.State{worker.StateRunning}, final: worker.StateFailed},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			m := worker.NewManager()
			if _, err := m.Create("job"); err != nil {
				t.Fatalf("Create: %v", err)
			}
			for _, state := range tc.setup {
				if _, err := m.Transition("job", state); err != nil {
					t.Fatalf("setup transition to %q: %v", state, err)
				}
			}
			job, err := m.Transition("job", tc.final)
			if err != nil {
				t.Fatalf("transition to %q: %v", tc.final, err)
			}
			if job.State != tc.final {
				t.Fatalf("state = %q, want %q", job.State, tc.final)
			}
			if !tc.final.Terminal() {
				t.Fatalf("%q should be terminal", tc.final)
			}
			if _, err := m.Transition("job", tc.final); err != nil {
				t.Fatalf("repeating terminal state: %v", err)
			}
		})
	}
}

func TestInvalidTransitions(t *testing.T) {
	cases := []struct {
		name  string
		setup []worker.State
		to    worker.State
	}{
		{name: "queued to done", to: worker.StateDone},
		{name: "queued to failed", to: worker.StateFailed},
		{name: "done to running", setup: []worker.State{worker.StateRunning, worker.StateDone}, to: worker.StateRunning},
		{name: "failed to queued", setup: []worker.State{worker.StateRunning, worker.StateFailed}, to: worker.StateQueued},
		{name: "cancelled to running", setup: []worker.State{worker.StateCancelled}, to: worker.StateRunning},
		{name: "unknown state", to: worker.State("unknown")},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			m := worker.NewManager()
			if _, err := m.Create("job"); err != nil {
				t.Fatalf("Create: %v", err)
			}
			for _, state := range tc.setup {
				if _, err := m.Transition("job", state); err != nil {
					t.Fatalf("setup transition to %q: %v", state, err)
				}
			}
			current, found := m.Get("job")
			if !found {
				t.Fatal("job missing")
			}

			job, err := m.Transition("job", tc.to)
			if !errors.Is(err, worker.ErrInvalidTransition) {
				t.Fatalf("error = %v, want ErrInvalidTransition", err)
			}
			var transitionErr *worker.TransitionError
			if !errors.As(err, &transitionErr) {
				t.Fatalf("error %v is not a *TransitionError", err)
			}
			if transitionErr.From != current.State || transitionErr.To != tc.to {
				t.Fatalf("TransitionError = %+v, want from %q to %q", transitionErr, current.State, tc.to)
			}
			if job.State != current.State {
				t.Fatalf("state changed on rejected transition: %q -> %q", current.State, job.State)
			}
		})
	}
}

func TestCreateErrorsAndUnknownJob(t *testing.T) {
	m := worker.NewManager()

	if _, err := m.Create(""); !errors.Is(err, worker.ErrInvalidID) {
		t.Fatalf("Create empty id error = %v, want ErrInvalidID", err)
	}
	if _, err := m.Create("job"); err != nil {
		t.Fatalf("Create: %v", err)
	}
	if _, err := m.Create("job"); !errors.Is(err, worker.ErrJobExists) {
		t.Fatalf("duplicate Create error = %v, want ErrJobExists", err)
	}
	if _, err := m.Transition("missing", worker.StateRunning); !errors.Is(err, worker.ErrUnknownJob) {
		t.Fatalf("unknown Transition error = %v, want ErrUnknownJob", err)
	}
	if _, ok := m.Get("missing"); ok {
		t.Fatal("Get returned an unknown job")
	}
	if got := m.Len(); got != 1 {
		t.Fatalf("Len = %d, want 1", got)
	}
}

func TestConcurrentIdempotentTransitions(t *testing.T) {
	m := worker.NewManager()
	if _, err := m.Create("job"); err != nil {
		t.Fatalf("Create: %v", err)
	}

	var wg sync.WaitGroup
	errs := make(chan error, 64)
	for i := 0; i < 64; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			_, err := m.Transition("job", worker.StateRunning)
			errs <- err
		}()
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		if err != nil {
			t.Fatalf("concurrent transition: %v", err)
		}
	}

	job, ok := m.Get("job")
	if !ok || job.State != worker.StateRunning {
		t.Fatalf("final state = %+v, want running", job)
	}
}

func TestCanTransition(t *testing.T) {
	allowed := [][2]worker.State{
		{worker.StateQueued, worker.StateQueued},
		{worker.StateQueued, worker.StateRunning},
		{worker.StateQueued, worker.StateCancelled},
		{worker.StateRunning, worker.StateRunning},
		{worker.StateRunning, worker.StateDone},
		{worker.StateRunning, worker.StateFailed},
		{worker.StateRunning, worker.StateCancelled},
		{worker.StateDone, worker.StateDone},
		{worker.StateFailed, worker.StateFailed},
		{worker.StateCancelled, worker.StateCancelled},
	}
	for _, pair := range allowed {
		if !worker.CanTransition(pair[0], pair[1]) {
			t.Errorf("CanTransition(%q, %q) = false, want true", pair[0], pair[1])
		}
	}

	rejected := [][2]worker.State{
		{"", worker.StateQueued},
		{worker.StateQueued, ""},
		{worker.StateQueued, worker.StateDone},
		{worker.StateRunning, worker.StateQueued},
		{worker.StateDone, worker.StateRunning},
	}
	for _, pair := range rejected {
		if worker.CanTransition(pair[0], pair[1]) {
			t.Errorf("CanTransition(%q, %q) = true, want false", pair[0], pair[1])
		}
	}
}
