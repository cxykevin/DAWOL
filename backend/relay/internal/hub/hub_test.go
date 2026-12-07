// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package hub_test

import (
	"sync"
	"testing"

	"github.com/cxykevin/dawol/backend/relay/internal/hub"
)

type fakeClient struct {
	id string

	mu       sync.Mutex
	messages [][]byte
}

func (c *fakeClient) ID() string { return c.id }

func (c *fakeClient) Send(payload []byte) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.messages = append(c.messages, append([]byte(nil), payload...))
}

func (c *fakeClient) received() []string {
	c.mu.Lock()
	defer c.mu.Unlock()
	out := make([]string, len(c.messages))
	for i, message := range c.messages {
		out[i] = string(message)
	}
	return out
}

func TestJoinLeaveAndBroadcast(t *testing.T) {
	h := hub.New()
	alice := &fakeClient{id: "alice"}
	bob := &fakeClient{id: "bob"}
	carol := &fakeClient{id: "carol"}

	h.Join("room-1", alice)
	h.Join("room-1", bob)
	h.Join("room-2", carol)

	if got := h.RoomCount(); got != 2 {
		t.Fatalf("RoomCount = %d, want 2", got)
	}
	if got := h.ConnectionCount(); got != 3 {
		t.Fatalf("ConnectionCount = %d, want 3", got)
	}

	if got := h.Broadcast("room-1", alice, []byte("hello")); got != 1 {
		t.Fatalf("Broadcast recipients = %d, want 1", got)
	}
	if got := bob.received(); len(got) != 1 || got[0] != "hello" {
		t.Fatalf("bob received %v, want [hello]", got)
	}
	if got := alice.received(); len(got) != 0 {
		t.Fatalf("sender received its own message: %v", got)
	}
	if got := carol.received(); len(got) != 0 {
		t.Fatalf("other room received the message: %v", got)
	}

	// Joining twice must not duplicate the membership.
	h.Join("room-1", alice)
	if got := h.ConnectionCount(); got != 3 {
		t.Fatalf("ConnectionCount after duplicate join = %d, want 3", got)
	}

	h.Leave("room-1", bob)
	if got := h.Members("room-1"); len(got) != 1 || got[0] != "alice" {
		t.Fatalf("Members after leave = %v, want [alice]", got)
	}
	if got := h.Broadcast("room-1", nil, []byte("again")); got != 1 {
		t.Fatalf("Broadcast recipients after leave = %d, want 1", got)
	}
	if got := alice.received(); len(got) != 1 || got[0] != "again" {
		t.Fatalf("alice received %v, want [again]", got)
	}
	if got := bob.received(); len(got) != 1 {
		t.Fatalf("bob received after leaving: %v", got)
	}

	h.Leave("room-1", alice)
	if got := h.RoomCount(); got != 1 {
		t.Fatalf("RoomCount after emptying room = %d, want 1", got)
	}
	h.Leave("room-1", alice) // idempotent
	if got := h.Broadcast("room-1", nil, []byte("nobody")); got != 0 {
		t.Fatalf("Broadcast to empty room = %d, want 0", got)
	}
}

func TestBroadcastCopiesPayloadForLateMutation(t *testing.T) {
	h := hub.New()
	client := &fakeClient{id: "c"}
	h.Join("room", client)

	payload := []byte("original")
	h.Broadcast("room", nil, payload)
	payload[0] = 'X'

	got := client.received()
	if len(got) != 1 || got[0] != "original" {
		t.Fatalf("client received %v, want [original]", got)
	}
}

func TestConcurrentJoinLeave(t *testing.T) {
	h := hub.New()
	var wg sync.WaitGroup
	for i := 0; i < 32; i++ {
		client := &fakeClient{id: string(rune('a' + i%26))}
		wg.Add(2)
		go func() {
			defer wg.Done()
			h.Join("room", client)
		}()
		go func() {
			defer wg.Done()
			h.Leave("room", client)
		}()
	}
	wg.Wait()
	if got := h.ConnectionCount(); got < 0 {
		t.Fatalf("ConnectionCount = %d", got)
	}
}
