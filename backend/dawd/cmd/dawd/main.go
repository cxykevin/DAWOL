// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Command dawd serves the DAWOL data plane: version/health endpoints and the
// local WebDAV backend.
package main

import (
	"context"
	"errors"
	"flag"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/cxykevin/dawol/backend/dawd/internal/httpapi"
	"github.com/cxykevin/dawol/backend/shared"
)

// Build metadata, overridable with -ldflags "-X main.version=...".
var (
	version          = "dev"
	commit           = ""
	engineVersion    = ""
	contractsVersion = "v1"
	buildTime        = ""
)

func main() {
	var (
		addr     = flag.String("addr", ":8080", "listen address")
		root     = flag.String("data", "data", "directory exposed under /dav/")
		logLevel = flag.String("log-level", "info", "debug, info, warn or error")
	)
	flag.Parse()

	logger := slog.New(slog.NewJSONHandler(os.Stdout, &slog.HandlerOptions{Level: parseLevel(*logLevel)}))
	slog.SetDefault(logger)

	info := shared.NewVersionInfo("dawd")
	info.Version = version
	info.Commit = commit
	info.EngineVersion = engineVersion
	info.ContractsVersion = contractsVersion
	info.BuildTime = buildTime

	handler, err := httpapi.New(httpapi.Config{
		Root:    *root,
		Version: info,
		Logger:  logger,
	})
	if err != nil {
		logger.Error("failed to build handler", "error", err)
		os.Exit(1)
	}

	srv := &http.Server{
		Addr:              *addr,
		Handler:           handler,
		ReadHeaderTimeout: 10 * time.Second,
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	go func() {
		<-ctx.Done()
		shutdownCtx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		if err := srv.Shutdown(shutdownCtx); err != nil {
			logger.Error("graceful shutdown failed", "error", err)
		}
	}()

	logger.Info("dawd listening", "addr", *addr, "root", *root, "version", version)
	if err := srv.ListenAndServe(); err != nil && !errors.Is(err, http.ErrServerClosed) {
		logger.Error("server stopped", "error", err)
		os.Exit(1)
	}
}

func parseLevel(value string) slog.Level {
	switch strings.ToLower(strings.TrimSpace(value)) {
	case "debug":
		return slog.LevelDebug
	case "warn", "warning":
		return slog.LevelWarn
	case "error":
		return slog.LevelError
	default:
		return slog.LevelInfo
	}
}
