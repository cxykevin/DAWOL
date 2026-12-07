// SPDX-License-Identifier: AGPL-3.0-or-later

//! View models for real-time collaboration UI.
//!
//! This crate is deliberately transport free: `daw-collab` owns CRDT snapshots
//! and the wire protocol, while `daw-collab-ui` turns those snapshots into the
//! small values the paint layer needs — connection status, remote presence,
//! read-only gates and compound clip badges.
//!
//! ```
//! use daw_collab_ui::{CollabView, ConnectionState, PeerColor, PeerPresence};
//!
//! let mut view = CollabView::new("client-a");
//! view.set_connection(ConnectionState::Online);
//! view.upsert_peer(
//!     PeerPresence::new("client-b", "Bob", PeerColor::rgb(0xE0, 0x7A, 0x5F)),
//!     1_000,
//! );
//! assert_eq!(view.peer_count(1_000), 1);
//! assert!(view.allows_edits());
//! ```

#![forbid(unsafe_code)]

pub mod compound;
pub mod connection;
pub mod presence;
pub mod view;

pub use compound::{BadgeKind, CompoundClipBadge};
pub use connection::ConnectionState;
pub use presence::{PeerColor, PeerPresence, Selection, DEFAULT_PITCH, DEFAULT_TTL_MS};
pub use view::CollabView;
