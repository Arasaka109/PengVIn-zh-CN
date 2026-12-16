use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Segment {
    Warmup,
    Measured,
    Cooldown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Interrupted,
    TitleFailed,
    DeviceLost,
    RouteMismatch,
    RouteAborted,
    CameraRetaken,
    PresentRejected,
    SettingsMismatch,
    Uncertified,
    RouteUnqualified,
    InstrumentsOn,
    CardFault,
    UrgentCompile,
    MemoryPressure,
    VramNearLimit,
    GttNearLimit,
    HudChanged,
    DisplayChanged,
    FocusLost,
    MissingRunEnd,
    MissingSamples,
    MissingProvenance,
    InvalidSegments,
    InvalidPresentSequence,
    EventLoss,
    IncompleteFlush,
    MissingLaunchSnapshot,
    MissingInstruments,
    MissingDisplayCheck,
    MissingCardFaults,
    MissingUrgentCompiles,
    MissingMemoryPressure,
    MissingVram,
    MissingGtt,
    MissingHudTiming,
    ExportFailed,
}

impl Reason {
    pub fn missing_evidence(self) -> bool {
        matches!(
            self,
            Self::MissingRunEnd
                | Self::MissingSamples
                | Self::MissingProvenance
                | Self::InvalidSegments
                | Self::InvalidPresentSequence
                | Self::EventLoss
                | Self::IncompleteFlush
                | Self::MissingLaunchSnapshot
                | Self::MissingInstruments
                | Self::MissingDisplayCheck
                | Self::MissingCardFaults
                | Self::MissingUrgentCompiles
                | Self::MissingMemoryPressure
                | Self::MissingVram
                | Self::MissingGtt
                | Self::MissingHudTiming
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Interrupted => "Run interrupted",
            Self::TitleFailed => "The title stopped unexpectedly",
            Self::DeviceLost => "GPU device lost",
            Self::RouteMismatch => "Unexpected benchmark route",
            Self::RouteAborted => "Route interrupted",
            Self::CameraRetaken => "Camera control interrupted",
            Self::PresentRejected => "Frame presentation failed",
            Self::SettingsMismatch => "Benchmark settings mismatch",
            Self::Uncertified => "Route not certified",
            Self::RouteUnqualified => "Custom route",
            Self::InstrumentsOn => "Diagnostics enabled",
            Self::CardFault => "GPU fault detected",
            Self::UrgentCompile => "Shader compilation during measurement",
            Self::MemoryPressure => "High memory pressure",
            Self::VramNearLimit => "VRAM usage near capacity",
            Self::GttNearLimit => "GTT usage near capacity",
            Self::HudChanged => "Performance HUD changed",
            Self::DisplayChanged => "Display settings changed since launch",
            Self::FocusLost => "Window lost focus",
            Self::MissingRunEnd => "Run completion not recorded",
            Self::MissingSamples => "Missing frame samples",
            Self::MissingProvenance => "Incomplete run information",
            Self::InvalidSegments => "Incomplete benchmark segments",
            Self::InvalidPresentSequence => "Inconsistent frame sequence",
            Self::EventLoss => "Missing benchmark events",
            Self::IncompleteFlush => "Incomplete event recording",
            Self::MissingLaunchSnapshot => "Launch settings unavailable",
            Self::MissingInstruments => "Profiling status unknown",
            Self::MissingDisplayCheck => "Display settings unavailable",
            Self::MissingCardFaults => "GPU fault data unavailable",
            Self::MissingUrgentCompiles => "Shader compilation data unavailable",
            Self::MissingMemoryPressure => "Memory pressure data unavailable",
            Self::MissingVram => "VRAM usage unavailable",
            Self::MissingGtt => "GTT usage unavailable",
            Self::MissingHudTiming => "HUD timing unavailable",
            Self::ExportFailed => "Report not saved",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Verdict {
    Yes,
    #[serde(alias = "not_shown")]
    No {
        reasons: Vec<Reason>,
    },
}

impl Verdict {
    pub fn reasons(self) -> Vec<Reason> {
        match self {
            Self::Yes => Vec::new(),
            Self::No { reasons } => reasons,
        }
    }
}
