use thiserror::Error;

use crate::state::EngineState;

#[derive(Debug, Error)]
pub enum TunesError {
    #[error("invalid equalizer parameter: {0}")]
    InvalidParameter(String),

    #[error("invalid engine state transition: {from:?} -> {to:?}")]
    InvalidStateTransition { from: EngineState, to: EngineState },

    #[error("pipewire error: {0}")]
    PipeWire(String),

    #[error("audio device unavailable: {0}")]
    DeviceUnavailable(String),

    #[error("routing loop rejected for node: {0}")]
    RoutingLoopRejected(String),

    #[error("ipc protocol error: {0}")]
    Ipc(String),

    #[error("filesystem or io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

pub type TunesResult<T> = Result<T, TunesError>;
