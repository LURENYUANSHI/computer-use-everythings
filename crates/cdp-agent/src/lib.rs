pub mod discovery;
pub mod dom_ui;
pub mod orchestrator;
pub mod profiles;
pub mod session;
pub mod state_machine;

pub use discovery::{discover_targets, parse_ports_env, CdpTargetInfo, DEFAULT_CDP_PORTS};
pub use dom_ui::{
    observe_cdp_dom, perform_cdp_action, CdpDomActionRequest, CdpDomActionResult, DomElement,
    DomPageSnapshot, DomRect,
};
pub use orchestrator::{DispatchReceipt, DispatchRequest, SubAgentOrchestrator};
pub use profiles::AppProfile;
pub use state_machine::{DomObservation, StabilityTracker, SubAgentTask, TaskState};
