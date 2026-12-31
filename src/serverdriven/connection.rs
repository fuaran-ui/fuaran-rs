//! One live connection binds a [`Session`] to a [`Channel`]. On each inbound
//! event it steps the driver, advances the op sequence, and pushes a [`Frame`]
//! when the step produced ops. A rejected step pushes nothing, leaves the session
//! unchanged, and **records the typed reject** (the always-on audit trail). Every
//! frame is buffered for reconnect-replay: a bounded per-connection buffer
//! re-pushes frames newer than the client's last-applied `seq` across a transport
//! drop ([`Connection::resync`]).

use std::collections::VecDeque;

use super::channel::{Channel, ChannelError};
use super::driver::{Reject, RejectReason, Session};
use super::frame::{Event, Frame};

/// Bounds the per-connection reconnect-replay buffer, in frames. At capacity the
/// OLDEST frame is evicted, so a never-reconnecting client cannot grow server
/// memory without limit; a client reconnecting from behind the retained window
/// gets a partial replay.
pub const DEFAULT_REPLAY_BUFFER_CAPACITY: usize = 512;

/// Bounds the per-connection reject trail, in rejects. At capacity the OLDEST
/// reject is evicted.
///
/// The trail was an unbounded `Vec`, and rejects are the one thing a hostile or
/// merely broken client can produce at will: every check that refuses an event —
/// a forged node id, an illegitimate event name, a denied capability — appends
/// one and pushes no frame, so the cheapest possible client behaviour grows
/// server memory forever while doing nothing a server would notice as traffic.
/// The replay buffer next to it was bounded for exactly this reason; the audit
/// trail was not.
///
/// Larger than the frame buffer on purpose: a burst of rejects is the situation
/// the trail exists to record, so it should retain more of one, not less.
pub const DEFAULT_REJECT_TRAIL_CAPACITY: usize = 1024;

/// Drives one [`Session`] through one [`Channel`], buffering frames for
/// reconnect-replay. Single-threaded per connection (a real transport serialises
/// a connection's inbound events).
pub struct Connection<C: Channel> {
    conn_id: String,
    session: Session,
    channel: C,
    seq: u64,
    buffer: VecDeque<Frame>,
    buffer_cap: usize,
    rejects: Vec<Reject>,
    reject_head: usize,
    reject_cap: usize,
    /// Rejects evicted from the trail. The count is kept because a trail that
    /// silently forgets is worse than a short one: an operator reading 1 024
    /// rejects must be able to tell "these are all of them" from "these are the
    /// most recent of very many".
    rejects_dropped: u64,
}

impl<C: Channel> Connection<C> {
    /// Bind a session to a channel with the default replay-buffer capacity.
    pub fn new(conn_id: impl Into<String>, session: Session, channel: C) -> Self {
        Connection {
            conn_id: conn_id.into(),
            session,
            channel,
            seq: 0,
            buffer: VecDeque::new(),
            buffer_cap: DEFAULT_REPLAY_BUFFER_CAPACITY,
            rejects: Vec::new(),
            reject_head: 0,
            reject_cap: DEFAULT_REJECT_TRAIL_CAPACITY,
            rejects_dropped: 0,
        }
    }

    /// Override the reject-trail capacity (builder-style). A zero is ignored
    /// rather than meaning "unbounded" — an unbounded trail is the defect this
    /// cap closes, and a zero arriving from an uninitialised config must not
    /// silently reinstate it.
    pub fn with_reject_trail_capacity(mut self, capacity: usize) -> Self {
        if capacity > 0 {
            self.reject_cap = capacity;
        }
        self
    }

    /// How many rejects were evicted from the trail because it was full.
    /// Non-zero means [`Connection::rejects`] is a tail, not the whole record.
    pub fn rejects_dropped(&self) -> u64 {
        self.rejects_dropped
    }

    /// Override the replay-buffer capacity (builder-style).
    pub fn with_replay_buffer_capacity(mut self, capacity: usize) -> Self {
        if capacity > 0 {
            self.buffer_cap = capacity;
        }
        self
    }

    pub fn conn_id(&self) -> &str {
        &self.conn_id
    }

    /// The current op sequence pushed to this connection.
    pub fn sequence(&self) -> u64 {
        self.seq
    }

    /// The current server-held session.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The channel this connection pushes through.
    pub fn channel(&self) -> &C {
        &self.channel
    }

    /// The RETAINED rejected steps, oldest first — the bounded audit trail.
    /// Check [`Connection::rejects_dropped`] before reading this as complete.
    pub fn rejects(&self) -> &[Reject] {
        &self.rejects[self.reject_head..]
    }

    /// Step the connection with one inbound event: drive the session, advance the
    /// op sequence, and push a [`Frame`] when the step produced ops. A rejected
    /// step records the typed reject and changes nothing. An event addressed to a
    /// different `conn_id` is ignored.
    pub fn handle(&mut self, ev: &Event) -> Result<(), ChannelError> {
        if !ev.conn_id.is_empty() && ev.conn_id != self.conn_id {
            return Ok(());
        }
        match self.session.step(ev) {
            Err(reject) => {
                self.record_reject(reject);
                Ok(())
            }
            Ok(ops) if ops.is_empty() => Ok(()), // legitimate no-op — no frame, no seq advance.
            Ok(ops) => {
                self.seq += 1;
                let frame = Frame { seq: self.seq, ops };
                self.buffer_frame(frame.clone());
                self.channel.push(&frame)
            }
        }
    }

    /// Append to the reject trail, evicting the oldest at capacity in amortized
    /// O(1) while keeping [`Connection::rejects`] an O(1) contiguous slice.
    fn record_reject(&mut self, reject: Reject) {
        while self.rejects.len() - self.reject_head >= self.reject_cap
            && self.rejects.len() > self.reject_head
        {
            // Release owned heap allocations on the evicted slot immediately.
            self.rejects[self.reject_head] = Reject {
                reason: RejectReason::UnknownNode,
                node_id: String::new(),
                message: String::new(),
                missing_capabilities: Vec::new(),
            };
            self.reject_head += 1;
            self.rejects_dropped += 1;
            if self.reject_head >= self.reject_cap {
                self.rejects.drain(..self.reject_head);
                self.reject_head = 0;
            }
        }
        self.rejects.push(reject);
    }

    fn buffer_frame(&mut self, frame: Frame) {
        while self.buffer.len() >= self.buffer_cap && !self.buffer.is_empty() {
            self.buffer.pop_front();
        }
        self.buffer.push_back(frame);
    }

    /// Re-push every RETAINED buffered frame newer than `last_seq` — the
    /// transport-agnostic reconnect replay. A backend calls this when a client
    /// reconnects carrying its last-applied sequence, so a brief transport drop
    /// loses no state. The buffer is bounded: a client reconnecting from behind
    /// the retained window gets only the retained tail. Returns the number of
    /// frames replayed, or the first push error.
    pub fn resync(&mut self, last_seq: u64) -> Result<usize, ChannelError> {
        let to_replay: Vec<Frame> = self
            .buffer
            .iter()
            .filter(|f| f.seq > last_seq)
            .cloned()
            .collect();
        let mut replayed = 0;
        for frame in &to_replay {
            self.channel.push(frame)?;
            replayed += 1;
        }
        Ok(replayed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serverdriven::channel::InMemoryChannel;
    use crate::wire::{decode_node, decode_op};

    const TREE_JSON: &str = r#"{"id":"root","kind":{"$type":"Box","children":[{"id":"btn","kind":{"$type":"Button","label":{"$type":"Literal","text":"Go"},"onClick":{"$type":"Chain","ops":[]}}}],"layout":{"$type":"Auto"},"role":"Group"}}"#;

    fn test_session() -> Session {
        let tree = decode_node(TREE_JSON).expect("tree decodes");
        Session::new(
            tree,
            Box::new(|_tree, _ev| {
                let op =
                    decode_op(r#"{"$type":"PatchStyle","style":{"tone":"Brand"},"target":"btn"}"#)
                        .expect("op decodes");
                Ok(vec![op])
            }),
        )
    }

    fn event_for(node_id: &str) -> Event {
        Event {
            conn_id: "c1".into(),
            node_id: node_id.into(),
            event: "click".into(),
            payload: String::new(),
            last_seq: 0,
        }
    }

    #[test]
    fn vecdeque_replay_buffer_evicts_oldest_and_resyncs_in_order_past_capacity() {
        let mut conn = Connection::new("c1", test_session(), InMemoryChannel::new())
            .with_replay_buffer_capacity(3);

        for _ in 0..10 {
            conn.handle(&event_for("btn")).expect("handle succeeds");
        }
        assert_eq!(conn.sequence(), 10);

        // Retained window is [8, 9, 10].
        let before = conn.channel().pushed().len();
        let replayed_all = conn.resync(0).expect("resync from 0");
        assert_eq!(replayed_all, 3);
        let tail = &conn.channel().pushed()[before..];
        let seqs: Vec<u64> = tail.iter().map(|f| f.seq).collect();
        assert_eq!(seqs, vec![8, 9, 10]);

        // Partial resync from seq 8 replays [9, 10].
        let before_partial = conn.channel().pushed().len();
        let replayed_partial = conn.resync(8).expect("resync from 8");
        assert_eq!(replayed_partial, 2);
        let partial_seqs: Vec<u64> = conn.channel().pushed()[before_partial..]
            .iter()
            .map(|f| f.seq)
            .collect();
        assert_eq!(partial_seqs, vec![9, 10]);

        // Up-to-date resync replays nothing.
        assert_eq!(conn.resync(10).expect("resync from 10"), 0);
    }

    #[test]
    fn sliding_reject_trail_compacts_across_multiple_windows_preserving_fifo_order() {
        let mut conn = Connection::new("c1", test_session(), InMemoryChannel::new())
            .with_reject_trail_capacity(4);

        for i in 0..15 {
            conn.handle(&event_for(&format!("missing-{i}")))
                .expect("reject recorded");
        }

        assert_eq!(conn.rejects_dropped(), 11);
        let retained_ids: Vec<&str> = conn.rejects().iter().map(|r| r.node_id.as_str()).collect();
        assert_eq!(
            retained_ids,
            vec!["missing-11", "missing-12", "missing-13", "missing-14"]
        );
    }
}
