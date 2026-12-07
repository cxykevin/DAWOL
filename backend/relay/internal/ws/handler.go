// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Package ws adapts WebSocket connections to relay hub clients.
package ws

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"log/slog"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"
	"github.com/cxykevin/dawol/backend/relay/internal/hub"
)

const (
	defaultMaxMessageBytes = 256 << 10
	defaultQueueSize       = 64
	writeTimeout           = 10 * time.Second
)

// Handler upgrades /v1/collab/ws requests and broadcasts every binary update
// to the other members of the room named by the "room" query parameter.
type Handler struct {
	Hub *hub.Hub
	// OriginPatterns lists extra origins accepted by the handshake. The
	// request host is always accepted.
	OriginPatterns  []string
	Logger          *slog.Logger
	MaxMessageBytes int64
	QueueSize       int
}

// New builds a handler with relay defaults.
func New(h *hub.Hub, logger *slog.Logger, originPatterns []string) *Handler {
	if h == nil {
		h = hub.New()
	}
	if logger == nil {
		logger = slog.Default()
	}
	return &Handler{
		Hub:             h,
		OriginPatterns:  originPatterns,
		Logger:          logger,
		MaxMessageBytes: defaultMaxMessageBytes,
		QueueSize:       defaultQueueSize,
	}
}

// ServeHTTP implements http.Handler.
func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	room := strings.TrimSpace(r.URL.Query().Get("room"))
	if room == "" {
		http.Error(w, "missing room query parameter", http.StatusBadRequest)
		return
	}

	conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{
		OriginPatterns:  h.OriginPatterns,
		CompressionMode: websocket.CompressionDisabled,
	})
	if err != nil {
		h.Logger.Warn("websocket handshake failed", "error", err, "room", room)
		return
	}

	maxMessage := h.MaxMessageBytes
	if maxMessage <= 0 {
		maxMessage = defaultMaxMessageBytes
	}
	conn.SetReadLimit(maxMessage)

	queueSize := h.QueueSize
	if queueSize <= 0 {
		queueSize = defaultQueueSize
	}

	client := &client{
		id:   newClientID(),
		conn: conn,
		send: make(chan []byte, queueSize),
		done: make(chan struct{}),
	}
	h.Hub.Join(room, client)
	defer h.Hub.Leave(room, client)
	defer client.close(websocket.StatusNormalClosure, "")

	// Accept hijacks the connection, so the request context must not be used
	// for the session lifetime.
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go client.writeLoop(ctx)

	h.Logger.Debug("relay client joined", "room", room, "client", client.id)
	for {
		_, payload, err := conn.Read(ctx)
		if err != nil {
			h.Logger.Debug("relay client read ended", "room", room, "client", client.id, "error", err)
			return
		}
		if int64(len(payload)) > maxMessage {
			client.close(websocket.StatusMessageTooBig, "message too large")
			return
		}
		h.Hub.Broadcast(room, client, payload)
	}
}

type client struct {
	id   string
	conn *websocket.Conn
	send chan []byte
	done chan struct{}

	closeOnce sync.Once
}

func (c *client) ID() string { return c.id }

// Send enqueues a copy of payload. A full queue marks the connection as a slow
// consumer instead of blocking the room.
func (c *client) Send(payload []byte) {
	message := append([]byte(nil), payload...)
	select {
	case <-c.done:
	case c.send <- message:
	default:
		c.close(websocket.StatusTryAgainLater, "slow consumer")
	}
}

func (c *client) close(code websocket.StatusCode, reason string) {
	c.closeOnce.Do(func() {
		close(c.done)
		_ = c.conn.Close(code, reason)
	})
}

func (c *client) writeLoop(ctx context.Context) {
	for {
		select {
		case <-ctx.Done():
			return
		case <-c.done:
			return
		case message := <-c.send:
			writeCtx, cancel := context.WithTimeout(ctx, writeTimeout)
			err := c.conn.Write(writeCtx, websocket.MessageBinary, message)
			cancel()
			if err != nil {
				c.close(websocket.StatusInternalError, "write failed")
				return
			}
		}
	}
}

func newClientID() string {
	var buf [8]byte
	if _, err := rand.Read(buf[:]); err != nil {
		return "client"
	}
	return hex.EncodeToString(buf[:])
}
