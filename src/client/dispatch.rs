//! Dispatching an event through the bounded loop, over a live session.
//!
//! [`crate::bounded`] is the loop; this is what lets a host that holds a
//! [`ClientSession`] run it. The session stays the single owner of the tree and
//! the store: each dispatch lends both to the loop for one step and adopts the
//! store the step left, so a state write made by an action and one made by
//! [`set_state`](ClientSession::set_state) land in the same place and are read by
//! the same renders.
//!
//! **Default-deny.** A session that has declared no [`DispatchPolicy`] refuses
//! every action, because the tree it holds arrived over a wire. What an admitted
//! event *reaches* is reported and never performed here: each effect comes back
//! with the denial the host's own policy gave it, where it gave one.

use crate::bounded::{
    BoundedDiagnostic, BoundedProgram, ClientEffect, Denial, EffectPolicy, EgressFloor, LiveEvent,
    ProgramReject,
};
use crate::wire::{Action, Node, TreeOp, encode_node};

use super::ClientSession;

/// Every action a policy can name, in Ordinal order. `tests/driver_semantics.rs`
/// holds it to the closed union.
pub const ACTION_NAMES: &[&str] = &[
    "AiTool",
    "Call",
    "Chain",
    "Choose",
    "CommitLocal",
    "Confirm",
    "Dispatch",
    "Focus",
    "Invoke",
    "Navigate",
    "Notify",
    "Print",
    "ReadFileBody",
    "Require",
    "SetState",
    "WriteToClipboard",
];

/// Which members of a closed vocabulary a policy admits. The default admits none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admitted {
    /// Every member — the named opt-in.
    All,
    /// Exactly the members named.
    Only(Vec<String>),
}

impl Default for Admitted {
    fn default() -> Self {
        Admitted::Only(Vec::new())
    }
}

impl Admitted {
    /// Admit exactly `names`, refusing one that is not in `vocabulary`: a
    /// misspelt name would otherwise read as admitted and never be.
    pub fn only(names: Vec<String>, vocabulary: &[&str]) -> Result<Self, String> {
        match names.iter().find(|n| !vocabulary.contains(&n.as_str())) {
            Some(unknown) => Err(format!("'{unknown}' is not in the vocabulary")),
            None => Ok(Admitted::Only(names)),
        }
    }

    fn admits(&self, name: &str) -> bool {
        match self {
            Admitted::All => true,
            Admitted::Only(names) => names.iter().any(|n| n == name),
        }
    }
}

/// What a dispatched event may do: which actions run, which client effects this
/// host performs, and where one that names a destination may send it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPolicy {
    pub actions: Admitted,
    pub effects: Admitted,
    pub egress: EgressFloor,
}

impl Default for DispatchPolicy {
    /// Nothing runs, nothing is performed, and nothing leaves this origin.
    fn default() -> Self {
        DispatchPolicy {
            actions: Admitted::default(),
            effects: Admitted::default(),
            egress: EgressFloor::LocalOnly,
        }
    }
}

impl DispatchPolicy {
    /// **The named opt-in to an allow-everything host.**
    pub fn permissive() -> Self {
        DispatchPolicy {
            actions: Admitted::All,
            effects: Admitted::All,
            egress: EgressFloor::AnyOrigin,
        }
    }

    /// Whether `action` may run. A composite is admitted only when every action
    /// the same step could run inside it is too, so naming `Chain` never admits
    /// what a chain carries. A confirm's continuations are not asked about here:
    /// the loop puts each to this same question when its answer arrives.
    fn admits_action(&self, action: &Action) -> bool {
        self.actions
            .admits(crate::bounded::actions::describe_action(action))
            && match action {
                Action::Chain(ops) => ops.iter().all(|a| self.admits_action(a)),
                Action::Choose {
                    when_true,
                    when_false,
                    ..
                } => {
                    self.admits_action(when_true)
                        && when_false.as_deref().is_none_or(|a| self.admits_action(a))
                }
                _ => true,
            }
    }

    fn effect_policy(&self) -> EffectPolicy {
        match &self.effects {
            Admitted::All => EffectPolicy::permissive(),
            Admitted::Only(arms) => arms
                .iter()
                .try_fold(EffectPolicy::default(), |policy, arm| policy.register(arm))
                // An arm outside the vocabulary names nothing a program can
                // reach; the whole declaration is unusable, so it admits nothing.
                .unwrap_or_default()
                .with_gate(|_| true),
        }
        .with_egress(self.egress.clone())
    }
}

/// One effect a step reached, and this host's own refusal of it where there was
/// one. The two travel together so that an effect cannot be read without the
/// answer to whether it may be performed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachedEffect {
    pub effect: ClientEffect,
    pub denial: Option<Denial>,
}

/// What one admitted event did.
#[derive(Debug, Clone)]
pub struct DispatchStep {
    /// The effects reached, in order.
    pub effects: Vec<ReachedEffect>,
    /// The ops taking the resolved tree as it stood before this step to the one
    /// that stands after it. Empty when nothing visible moved.
    pub delta: Vec<TreeOp>,
    /// The loop's documented-no-op and refused-action signals.
    pub diagnostics: Vec<BoundedDiagnostic>,
}

impl ClientSession {
    /// Declare what a dispatched event may do, replacing any earlier declaration.
    pub fn set_dispatch_policy(&mut self, policy: DispatchPolicy) {
        self.dispatch_policy = policy;
    }

    /// The loop over this session's tree and store. Rebuilt per use rather than
    /// held beside them: a second copy would have to be told of every
    /// `set_state` and every op, and would be wrong whenever it was not.
    fn program(&self) -> BoundedProgram {
        BoundedProgram::new(self.tree.clone()).with_store(self.sources.clone())
    }

    fn resolved_tree(&self) -> Node {
        self.program().resolved().clone()
    }

    /// The current tree with every binding the bounded loop resolves folded in,
    /// as canonical wire JSON — what [`dispatch`](Self::dispatch)'s delta is
    /// measured against. [`project_resolved`](Self::project_resolved) folds only
    /// `Transform`s and leaves a `State` binding for its reader to resolve; a
    /// host reading that one after a dispatch would not see the write.
    pub fn resolved_tree_json(&self) -> String {
        encode_node(&self.resolved_tree())
    }

    /// Run one event through the bounded loop: validate, price, interpret,
    /// re-resolve. An `Err` is an event the loop **refused**, and the session is
    /// exactly as it was.
    pub fn dispatch(&mut self, event: &LiveEvent) -> Result<DispatchStep, ProgramReject> {
        let policy = self.dispatch_policy.clone();
        let mut program = self
            .program()
            .with_pending(self.pending_confirms.clone())
            .with_dispatch_gate(move |action| policy.admits_action(action));
        let before = program.resolved().clone();

        // The resolved tree is read back through `resolved_tree` below rather than
        // off the step, so the delta's two ends come from one resolution.
        let step = program.handle_event(event);
        if let Some(reject) = step.rejected {
            return Err(reject);
        }

        let (store, pending) = program.into_store_and_pending();
        for (key, value) in &store.state {
            if self.sources.state.get(key) != Some(value) {
                self.prepared_sources.invalidate_state(key);
            }
        }
        self.sources = store;
        self.pending_confirms = pending;

        let performer = self.dispatch_policy.effect_policy();
        Ok(DispatchStep {
            effects: step
                .effects
                .into_iter()
                .map(|effect| ReachedEffect {
                    denial: performer.decide(&effect),
                    effect,
                })
                .collect(),
            delta: crate::diff::diff(&before, &self.resolved_tree()),
            diagnostics: step.diagnostics,
        })
    }
}
