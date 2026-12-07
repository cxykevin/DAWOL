// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Package hub tracks relay rooms and fans messages out to their members. It is
// transport agnostic: the WebSocket layer supplies a Client implementation.
package hub

import "sync"

// Client is one member of a room. Send must be safe to call from any
// goroutine, must not block the hub, and should copy payload if it retains it.
type Client interface {
	ID() string
	Send(payload []byte)
}

// Hub owns the room membership map.
type Hub struct {
	mu    sync.RWMutex
	rooms map[string]map[string]Client
}

// New returns an empty hub.
func New() *Hub {
	return &Hub{rooms: make(map[string]map[string]Client)}
}

// Join adds client to room. Joining twice with the same client replaces the
// previous registration instead of duplicating it.
func (h *Hub) Join(room string, client Client) {
	if client == nil {
		return
	}
	h.mu.Lock()
	defer h.mu.Unlock()

	if h.rooms == nil {
		h.rooms = make(map[string]map[string]Client)
	}
	members := h.rooms[room]
	if members == nil {
		members = make(map[string]Client)
		h.rooms[room] = members
	}
	members[client.ID()] = client
}

// Leave removes client from room. Leaving a room the client is not in is a
// no-op, and empty rooms are dropped.
func (h *Hub) Leave(room string, client Client) {
	if client == nil {
		return
	}
	h.mu.Lock()
	defer h.mu.Unlock()

	members := h.rooms[room]
	if members == nil {
		return
	}
	if _, ok := members[client.ID()]; ok {
		delete(members, client.ID())
	}
	if len(members) == 0 {
		delete(h.rooms, room)
	}
}

// Broadcast sends payload to every member of room except sender and returns
// the number of recipients. A nil sender broadcasts to every member.
func (h *Hub) Broadcast(room string, sender Client, payload []byte) int {
	h.mu.RLock()
	members := h.rooms[room]
	recipients := make([]Client, 0, len(members))
	for id, client := range members {
		if sender != nil && id == sender.ID() {
			continue
		}
		recipients = append(recipients, client)
	}
	h.mu.RUnlock()

	for _, client := range recipients {
		client.Send(payload)
	}
	return len(recipients)
}

// Members returns the sorted IDs of the clients currently in room.
func (h *Hub) Members(room string) []string {
	h.mu.RLock()
	defer h.mu.RUnlock()

	members := h.rooms[room]
	ids := make([]string, 0, len(members))
	for id := range members {
		ids = append(ids, id)
	}
	sortStrings(ids)
	return ids
}

// RoomCount returns the number of non-empty rooms.
func (h *Hub) RoomCount() int {
	h.mu.RLock()
	defer h.mu.RUnlock()
	return len(h.rooms)
}

// ConnectionCount returns the total number of room memberships.
func (h *Hub) ConnectionCount() int {
	h.mu.RLock()
	defer h.mu.RUnlock()

	total := 0
	for _, members := range h.rooms {
		total += len(members)
	}
	return total
}

func sortStrings(values []string) {
	for i := 1; i < len(values); i++ {
		for j := i; j > 0 && values[j] < values[j-1]; j-- {
			values[j], values[j-1] = values[j-1], values[j]
		}
	}
}
