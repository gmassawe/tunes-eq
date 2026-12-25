use serde::{Deserialize, Serialize};

use crate::error::{TunesError, TunesResult};

/// Explicit audio engine lifecycle states (see docs/architecture.md section 4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Initializing,
    Connecting,
    Ready,
    Processing,
    Bypassed,
    DeviceUnavailable,
    Reconnecting,
    Recovering,
    Failed,
    ShuttingDown,
}

impl EngineState {
    /// Returns true if transitioning from `self` to `next` is valid.
    pub fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return true;
        }

        use EngineState::*;
        matches!(
            (self, next),
            (Initializing, Connecting | Failed | ShuttingDown)
                | (Connecting, Ready | Reconnecting | Failed | ShuttingDown)
                | (
                    Ready,
                    Processing | Bypassed | DeviceUnavailable | Reconnecting | ShuttingDown
                )
                | (
                    Processing,
                    Bypassed | DeviceUnavailable | Reconnecting | ShuttingDown
                )
                | (
                    Bypassed,
                    Processing | DeviceUnavailable | Reconnecting | ShuttingDown
                )
                | (DeviceUnavailable, Ready | Reconnecting | ShuttingDown)
                | (Reconnecting, Recovering | Failed | ShuttingDown)
                | (Recovering, Ready | Reconnecting | Failed | ShuttingDown)
                | (Failed, Recovering | ShuttingDown)
        )
    }

    pub fn is_audio_active(self) -> bool {
        matches!(self, Self::Processing | Self::Bypassed)
    }
}

#[derive(Debug, Clone)]
pub struct EngineStateMachine {
    state: EngineState,
}

impl Default for EngineStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineStateMachine {
    pub fn new() -> Self {
        Self {
            state: EngineState::Initializing,
        }
    }

    pub fn state(&self) -> EngineState {
        self.state
    }

    pub fn transition(&mut self, next: EngineState) -> TunesResult<EngineState> {
        if !self.state.can_transition_to(next) {
            return Err(TunesError::InvalidStateTransition {
                from: self.state,
                to: next,
            });
        }
        self.state = next;
        Ok(self.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_lifecycle_transitions_succeed() {
        let mut sm = EngineStateMachine::new();
        assert_eq!(sm.state(), EngineState::Initializing);
        assert_eq!(
            sm.transition(EngineState::Connecting).unwrap(),
            EngineState::Connecting
        );
        assert_eq!(
            sm.transition(EngineState::Ready).unwrap(),
            EngineState::Ready
        );
        assert_eq!(
            sm.transition(EngineState::Processing).unwrap(),
            EngineState::Processing
        );
        assert_eq!(
            sm.transition(EngineState::Bypassed).unwrap(),
            EngineState::Bypassed
        );
        assert_eq!(
            sm.transition(EngineState::Processing).unwrap(),
            EngineState::Processing
        );
        assert_eq!(
            sm.transition(EngineState::DeviceUnavailable).unwrap(),
            EngineState::DeviceUnavailable
        );
        assert_eq!(
            sm.transition(EngineState::Ready).unwrap(),
            EngineState::Ready
        );
        assert_eq!(
            sm.transition(EngineState::Reconnecting).unwrap(),
            EngineState::Reconnecting
        );
        assert_eq!(
            sm.transition(EngineState::Recovering).unwrap(),
            EngineState::Recovering
        );
        assert_eq!(
            sm.transition(EngineState::Failed).unwrap(),
            EngineState::Failed
        );
        assert_eq!(
            sm.transition(EngineState::Recovering).unwrap(),
            EngineState::Recovering
        );
        assert_eq!(
            sm.transition(EngineState::Ready).unwrap(),
            EngineState::Ready
        );
        assert_eq!(
            sm.transition(EngineState::ShuttingDown).unwrap(),
            EngineState::ShuttingDown
        );
    }

    #[test]
    fn invalid_transitions_are_rejected() {
        let mut sm = EngineStateMachine::new();
        assert!(sm.transition(EngineState::Processing).is_err());
        sm.transition(EngineState::Connecting).unwrap();
        sm.transition(EngineState::Ready).unwrap();
        sm.transition(EngineState::ShuttingDown).unwrap();
        // ShuttingDown is terminal.
        assert!(sm.transition(EngineState::Ready).is_err());
        assert!(sm.transition(EngineState::Processing).is_err());
    }
}
