// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package ws_test

import (
	"context"
	"io"
	"log/slog"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
	"github.com/cxykevin/dawol/backend/relay/internal/hub"
	"github.com/cxykevin/dawol/backend/relay/internal/ws"
)

func TestWebSocketBroadcast(t *testing.T) {
	rooms := hub.New()
	logger := slog.New(slog.NewTextHandler(io.Discard, nil))
	srv := httptest.NewServer(ws.New(rooms, logger, nil))
	defer srv.Close()

	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()

	endpoint := "ws" + strings.TrimPrefix(srv.URL, "http") + "?room=test-room"
	first, _, err := websocket.Dial(ctx, endpoint, nil)
	if err != nil {
		t.Fatalf("dial first client: %v", err)
	}
	defer first.Close(websocket.StatusNormalClosure, "")

	second, _, err := websocket.Dial(ctx, endpoint, nil)
	if err != nil {
		t.Fatalf("dial second client: %v", err)
	}
	defer second.Close(websocket.StatusNormalClosure, "")

	waitFor(t, ctx, func() bool { return rooms.ConnectionCount() == 2 })

	if err := first.Write(ctx, websocket.MessageBinary, []byte("crdt-update")); err != nil {
		t.Fatalf("write update: %v", err)
	}
	typ, payload, err := second.Read(ctx)
	if err != nil {
		t.Fatalf("read broadcast: %v", err)
	}
	if typ != websocket.MessageBinary {
		t.Fatalf("message type = %v, want binary", typ)
	}
	if string(payload) != "crdt-update" {
		t.Fatalf("payload = %q, want crdt-update", payload)
	}
}

func waitFor(t *testing.T, ctx context.Context, condition func() bool) {
	t.Helper()
	for {
		if condition() {
			return
		}
		select {
		case <-ctx.Done():
			t.Fatal("condition not met before timeout")
		case <-time.After(5 * time.Millisecond):
		}
	}
}
