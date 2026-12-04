//! The fixed OOM conversion chain from `docs/design/16-model-manager.md` §8.
//!
//! Each candidate is tried once for a Job, at most five conversions happen, and
//! a failed candidate is never revisited. A missing verified Asset pauses the
//! Job in `waiting_input`; the chain never downloads models or falls back to a
//! cloud provider. Once a request has emitted partial output the Job becomes
//! `interrupted` and only an explicit resume continues it.

use std::collections::BTreeSet;

/// Fixed steps S0 through S5. The order is the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OomStep {
    S0,
    S1,
    S2,
    S3,
    S4,
    S5,
}

impl OomStep {
    pub fn as_str(self) -> &'static str {
        match self {
            OomStep::S0 => "S0",
            OomStep::S1 => "S1",
            OomStep::S2 => "S2",
            OomStep::S3 => "S3",
            OomStep::S4 => "S4",
            OomStep::S5 => "S5",
        }
    }

    pub fn next(self) -> Option<OomStep> {
        match self {
            OomStep::S0 => Some(OomStep::S1),
            OomStep::S1 => Some(OomStep::S2),
            OomStep::S2 => Some(OomStep::S3),
            OomStep::S3 => Some(OomStep::S4),
            OomStep::S4 => Some(OomStep::S5),
            OomStep::S5 => None,
        }
    }

    pub fn candidate(self) -> OomCandidate {
        match self {
            OomStep::S0 => OomCandidate {
                step: self,
                model_manifest_id: "qwen3-8b-q4_k_m",
                context_tokens: 16_384,
                kv_cache: KvCacheKind::Q8_0,
                backend: ComputeBackend::Gpu,
                flash_attention: true,
            },
            OomStep::S1 => OomCandidate {
                step: self,
                model_manifest_id: "qwen3-8b-q4_k_m",
                context_tokens: 8_192,
                kv_cache: KvCacheKind::Q8_0,
                backend: ComputeBackend::Gpu,
                flash_attention: true,
            },
            OomStep::S2 => OomCandidate {
                step: self,
                model_manifest_id: "qwen3-8b-q4_k_s",
                context_tokens: 8_192,
                kv_cache: KvCacheKind::Q8_0,
                backend: ComputeBackend::Gpu,
                flash_attention: true,
            },
            OomStep::S3 => OomCandidate {
                step: self,
                model_manifest_id: "qwen3-8b-iq4_xs",
                context_tokens: 4_096,
                kv_cache: KvCacheKind::Q8_0,
                backend: ComputeBackend::Gpu,
                flash_attention: true,
            },
            OomStep::S4 => OomCandidate {
                step: self,
                model_manifest_id: "qwen3-4b-q4_k_m",
                context_tokens: 4_096,
                kv_cache: KvCacheKind::Q8_0,
                backend: ComputeBackend::Gpu,
                flash_attention: true,
            },
            OomStep::S5 => OomCandidate {
                step: self,
                model_manifest_id: "qwen3-4b-q4_k_m",
                context_tokens: 4_096,
                kv_cache: KvCacheKind::F16,
                backend: ComputeBackend::Cpu,
                flash_attention: false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KvCacheKind {
    Q8_0,
    F16,
}

impl KvCacheKind {
    pub fn as_str(self) -> &'static str {
        match self {
            KvCacheKind::Q8_0 => "q8_0",
            KvCacheKind::F16 => "f16",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ComputeBackend {
    Gpu,
    Cpu,
}

impl ComputeBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            ComputeBackend::Gpu => "gpu",
            ComputeBackend::Cpu => "cpu",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OomCandidate {
    pub step: OomStep,
    /// `manifest.id`; callers resolve it to a verified Asset id before starting.
    pub model_manifest_id: &'static str,
    pub context_tokens: u32,
    pub kv_cache: KvCacheKind,
    pub backend: ComputeBackend,
    pub flash_attention: bool,
}

/// Maximum number of config-to-config conversions for one Job.
pub const MAX_TRANSITIONS: u8 = 5;

/// One compatibility probe (f16 KV / 8K context when the backend rejects the
/// preferred settings) per backend. It does not count as a crash restart but
/// does consume the five-transition budget.
pub const MAX_COMPAT_PROBES_PER_BACKEND: u8 = 1;

/// Which family the fixed chain may lower. The chain below is Qwen3-specific;
/// Hunyuan and user-imported GGUFs must never be silently replaced by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OomFamily {
    Qwen3,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OomDecision {
    /// Try the next fully-specified candidate. The Asset was verified present.
    Lowered {
        from: OomStep,
        to: OomStep,
        candidate: OomCandidate,
        transitions_used: u8,
    },
    /// The next candidate's verified Asset is missing. Pause in `waiting_input`;
    /// no download or cloud fallback happens here.
    MissingModel { candidate: OomCandidate },
    /// Partial output already left the process. Interrupt the Job and require an
    /// explicit resume.
    Interrupted { candidate: OomCandidate },
    /// The chain is exhausted (`OOM_EXHAUSTED`).
    Exhausted { candidate: OomCandidate },
    /// The selected model is not Qwen3. This tracker refuses to substitute a
    /// Qwen3 config; the caller must apply the model's own reduced candidates
    /// or stop for an explicit ProviderProfile change.
    ProfileChangeRequired,
}

#[derive(Debug)]
pub struct OomTracker {
    family: OomFamily,
    current: OomStep,
    tried: BTreeSet<OomStep>,
    transitions: u8,
    compat_probes: BTreeSet<ComputeBackend>,
}

impl OomTracker {
    /// Start a Qwen3 chain at the step matched by the hardware tier.
    pub fn new(start: OomStep) -> Self {
        Self::for_family(OomFamily::Qwen3, start)
    }

    /// Build a tracker that refuses to lower a non-Qwen3 model into this chain.
    pub fn for_family(family: OomFamily, start: OomStep) -> Self {
        let mut tried = BTreeSet::new();
        tried.insert(start);
        Self {
            family,
            current: start,
            tried,
            transitions: 0,
            compat_probes: BTreeSet::new(),
        }
    }

    pub fn family(&self) -> OomFamily {
        self.family
    }

    pub fn current_step(&self) -> OomStep {
        self.current
    }

    pub fn current(&self) -> OomCandidate {
        self.current.candidate()
    }

    pub fn transitions_used(&self) -> u8 {
        self.transitions
    }

    pub fn tried_steps(&self) -> impl Iterator<Item = OomStep> + '_ {
        self.tried.iter().copied()
    }

    /// Reserve the one allowed compatibility probe for `backend`. Returns false
    /// when the backend already used it or the transition budget is gone.
    pub fn try_compat_probe(&mut self, backend: ComputeBackend) -> bool {
        if self.compat_probes.contains(&backend) || self.transitions >= MAX_TRANSITIONS {
            return false;
        }
        self.compat_probes.insert(backend);
        self.transitions += 1;
        true
    }

    /// Handle an OOM or pre-start memory shortage.
    ///
    /// `asset_present` must check the installed, verified Asset for the
    /// candidate `manifest.id`. The call never installs anything.
    pub fn on_failure<F>(&mut self, partial_emitted: bool, mut asset_present: F) -> OomDecision
    where
        F: FnMut(&OomCandidate) -> bool,
    {
        if self.family != OomFamily::Qwen3 {
            return OomDecision::ProfileChangeRequired;
        }
        if partial_emitted {
            return OomDecision::Interrupted {
                candidate: self.current.candidate(),
            };
        }

        let from = self.current;
        let mut next = from.next();
        while let Some(step) = next {
            if self.tried.contains(&step) {
                next = step.next();
                continue;
            }
            if self.transitions >= MAX_TRANSITIONS {
                return OomDecision::Exhausted {
                    candidate: from.candidate(),
                };
            }
            let candidate = step.candidate();
            if !asset_present(&candidate) {
                return OomDecision::MissingModel { candidate };
            }

            self.tried.insert(step);
            self.transitions += 1;
            self.current = step;
            return OomDecision::Lowered {
                from,
                to: step,
                candidate,
                transitions_used: self.transitions,
            };
        }

        OomDecision::Exhausted {
            candidate: from.candidate(),
        }
    }
}
