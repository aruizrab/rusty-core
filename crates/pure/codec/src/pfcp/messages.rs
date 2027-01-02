//! The messages (TS 29.244 §7.4 and §7.5).

use alloc::{boxed::Box, vec::Vec};

use serde::Serialize;

use super::{
    AdditionalReports, AssociationUpdateFlags, Cause, CpFeatures, CreateBar, CreateFar, CreatePdr,
    CreateQer, CreateUrr, CreatedPdr, DeletionResponseFlags, DownlinkDataReport, EncodeError,
    ErrorIndicationReport, FSeid, FailedRuleId, FinalUsageReport, ModificationFlags, NodeId,
    NodeReportType, OverloadInformation, PathReport, PdnType, QueryUrr, ReleaseRequest, RemoveBar,
    RemoveFar, RemovePdr, RemoveQer, RemoveUrr, ReportResponseFlags, ReportType, Timer, Timestamp,
    UpFeatures, UpdateBar, UpdateBarInReport, UpdateFar, UpdatePdr, UpdateQer, UpdateUrr,
    UsageReport,
    element::{Conditions, Element, Fault, Notes, ensure, tables},
    rules::unconditional,
};

tables! {
    /// Asks whether the peer still works (TS 29.244 §7.4.2.1).
    HeartbeatRequest {
        /// When the sender started. A later time says that it lost its sessions.
        96 Mandatory started: Timestamp,
    }

    /// Answer to [`HeartbeatRequest`] (TS 29.244 §7.4.2.2).
    HeartbeatResponse {
        /// When the sender started.
        96 Mandatory started: Timestamp,
    }

    /// Asks to work together (TS 29.244 §7.4.4.1).
    AssociationSetupRequest {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// When the sender started.
        96 Mandatory started: Timestamp,
        /// What the sender can do, if it is a user plane function.
        43 Flags up_features: UpFeatures,
        /// What the sender can do, if it is a control plane function.
        89 Flags cp_features: CpFeatures,
    }

    /// Answer to [`AssociationSetupRequest`] (TS 29.244 §7.4.4.2).
    AssociationSetupResponse {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// Whether it accepts.
        19 Mandatory cause: Cause,
        /// When the sender started. Needed if it accepts. A rejection only has the
        /// cause and what explains it (TS 29.244 §7.2.3.2).
        96 Conditional started: Timestamp,
        /// What the sender can do, if it is a user plane function.
        43 Flags up_features: UpFeatures,
        /// What the sender can do, if it is a control plane function.
        89 Flags cp_features: CpFeatures,
    }

    /// Changes an association (TS 29.244 §7.4.4.3).
    AssociationUpdateRequest {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// What the sender can do now, if it is a user plane function.
        43 Optional up_features: UpFeatures,
        /// What the sender can do now, if it is a control plane function.
        89 Optional cp_features: CpFeatures,
        /// Whether the user plane function asks for the end of the association.
        111 Flags release: ReleaseRequest,
        /// How long the sessions may go on until then.
        112 Conditional graceful_period: Timer,
        /// What else the sender announces.
        162 Flags flags: AssociationUpdateFlags,
    }

    /// Answer to [`AssociationUpdateRequest`] (TS 29.244 §7.4.4.4).
    AssociationUpdateResponse {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// Whether it accepts.
        19 Mandatory cause: Cause,
        /// What the sender can do now, if it is a user plane function.
        43 Optional up_features: UpFeatures,
        /// What the sender can do now, if it is a control plane function.
        89 Optional cp_features: CpFeatures,
    }

    /// Ends an association and all its sessions (TS 29.244 §7.4.4.5).
    AssociationReleaseRequest {
        /// Name of the sender.
        60 Mandatory node: NodeId,
    }

    /// Answer to [`AssociationReleaseRequest`] (TS 29.244 §7.4.4.6).
    AssociationReleaseResponse {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// Whether it accepts.
        19 Mandatory cause: Cause,
    }

    /// Answer to a message of another version of the protocol (TS 29.244 §7.4.4.7).
    VersionNotSupportedResponse {}

    /// Reports something that is not about one session (TS 29.244 §7.4.5.1).
    #[derive(Serialize)]
    NodeReportRequest {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// What the report is about.
        101 Mandatory kind: NodeReportType,
        /// Tunnel peers that cannot be reached.
        102 Conditional failed_paths: PathReport,
        /// Tunnel peers that can be reached again.
        187 Conditional recovered_paths: PathReport,
    }

    /// Answer to [`NodeReportRequest`] (TS 29.244 §7.4.5.2).
    NodeReportResponse {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// Whether it accepts.
        19 Mandatory cause: Cause,
        /// Type of the element that is the reason to reject.
        40 Conditional offending_element: u16,
    }

    /// Creates a session (TS 29.244 §7.5.2).
    SessionEstablishmentRequest {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// Where the sender receives messages about the session.
        57 Mandatory cp_seid: FSeid,
        /// Packet detection rules.
        1 Several pdrs: CreatePdr,
        /// Forwarding action rules.
        3 Several fars: CreateFar,
        /// Usage reporting rules.
        6 Any urrs: CreateUrr,
        /// Rules for quality of service.
        7 Any qers: CreateQer,
        /// Buffering action rule.
        85 Optional bar: CreateBar,
        /// Kind of the data session.
        113 Conditional pdn_type: PdnType,
        /// Seconds without packets after which to report that.
        117 Optional inactivity_timer: u32,
    }

    /// Answer to [`SessionEstablishmentRequest`] (TS 29.244 §7.5.3).
    SessionEstablishmentResponse {
        /// Name of the sender.
        60 Mandatory node: NodeId,
        /// Whether it accepts.
        19 Mandatory cause: Cause,
        /// Type of the element that is the reason to reject.
        40 Conditional offending_element: u16,
        /// Where the sender receives messages about the session. Needed if it accepts.
        57 Conditional up_seid: FSeid,
        /// What it chose for the detection rules.
        8 Any created_pdrs: CreatedPdr,
        /// The rule that is the reason to reject.
        114 Conditional failed_rule: FailedRuleId,
        /// How much less to send, if the user plane function has too much to do.
        54 Optional overload: OverloadInformation,
    }

    /// Changes a session (TS 29.244 §7.5.4). The default changes nothing.
    #[derive(Default)]
    SessionModificationRequest {
        /// Where the sender receives messages about the session from now on.
        57 Conditional cp_seid: FSeid,
        /// Packet detection rules to remove.
        15 Any remove_pdrs: RemovePdr,
        /// Forwarding action rules to remove.
        16 Any remove_fars: RemoveFar,
        /// Usage reporting rules to remove.
        17 Any remove_urrs: RemoveUrr,
        /// Rules for quality of service to remove.
        18 Any remove_qers: RemoveQer,
        /// Buffering action rule to remove.
        87 Conditional remove_bar: RemoveBar,
        /// New packet detection rules.
        1 Any create_pdrs: CreatePdr,
        /// New forwarding action rules.
        3 Any create_fars: CreateFar,
        /// New usage reporting rules.
        6 Any create_urrs: CreateUrr,
        /// New rules for quality of service.
        7 Any create_qers: CreateQer,
        /// New buffering action rule.
        85 Conditional create_bar: CreateBar,
        /// Changes of packet detection rules.
        9 Any update_pdrs: UpdatePdr,
        /// Changes of forwarding action rules.
        10 Any update_fars: UpdateFar,
        /// Changes of usage reporting rules.
        13 Any update_urrs: UpdateUrr,
        /// Changes of rules for quality of service.
        14 Any update_qers: UpdateQer,
        /// Changes of the buffering action rule.
        86 Conditional update_bar: UpdateBar,
        /// What else to do.
        49 Flags flags: ModificationFlags,
        /// Usage reporting rules to report about now.
        77 Any query_urrs: QueryUrr,
        /// Seconds without packets after which to report that.
        117 Conditional inactivity_timer: u32,
        /// Number that the usage reports asked for will have.
        125 Optional query: u32,
    }

    /// Answer to [`SessionModificationRequest`] (TS 29.244 §7.5.5).
    SessionModificationResponse {
        /// Whether the sender accepts.
        19 Mandatory cause: Cause,
        /// Type of the element that is the reason to reject.
        40 Conditional offending_element: u16,
        /// What it chose for the new detection rules.
        8 Any created_pdrs: CreatedPdr,
        /// Usage reports that were asked for, or of rules that are gone.
        78 Any usage: UsageReport,
        /// The rule that is the reason to reject.
        114 Conditional failed_rule: FailedRuleId,
        /// How many usage reports follow.
        126 Conditional more_reports: AdditionalReports,
        /// How much less to send, if the user plane function has too much to do.
        54 Optional overload: OverloadInformation,
    }

    /// Ends a session (TS 29.244 §7.5.6).
    SessionDeletionRequest {}

    /// Answer to [`SessionDeletionRequest`] (TS 29.244 §7.5.7).
    SessionDeletionResponse {
        /// Whether the sender accepts.
        19 Mandatory cause: Cause,
        /// Type of the element that is the reason to reject.
        40 Conditional offending_element: u16,
        /// The last usage reports.
        79 Any usage: FinalUsageReport,
        /// How many usage reports follow.
        126 Conditional more_reports: AdditionalReports,
        /// How much less to send, if the user plane function has too much to do.
        54 Optional overload: OverloadInformation,
        /// What else to know.
        318 Flags flags: DeletionResponseFlags,
    }

    /// Reports something about a session (TS 29.244 §7.5.8).
    #[derive(Serialize)]
    SessionReportRequest {
        /// What the report is about.
        39 Mandatory kind: ReportType,
        /// Downlink data arrived that is not delivered.
        83 Conditional downlink_data: DownlinkDataReport,
        /// What was measured.
        80 Any usage: UsageReport,
        /// A tunnel peer does not know a tunnel.
        99 Conditional error_indication: ErrorIndicationReport,
        /// How many usage reports follow.
        126 Conditional more_reports: AdditionalReports,
        /// How much less to send, if the user plane function has too much to do.
        54 Optional overload: OverloadInformation,
    }

    /// Answer to [`SessionReportRequest`] (TS 29.244 §7.5.9).
    SessionReportResponse {
        /// Whether the sender accepts.
        19 Mandatory cause: Cause,
        /// Type of the element that is the reason to reject.
        40 Conditional offending_element: u16,
        /// Changes of the buffering action rule.
        12 Conditional update_bar: UpdateBarInReport,
        /// What else to do.
        50 Flags flags: ReportResponseFlags,
    }
}

unconditional! {
    HeartbeatRequest HeartbeatResponse AssociationSetupRequest AssociationUpdateRequest
    AssociationUpdateResponse AssociationReleaseRequest AssociationReleaseResponse
    VersionNotSupportedResponse SessionEstablishmentRequest SessionModificationRequest
    SessionDeletionRequest
}

/// Some reasons to reject have to say which element or rule is meant (TS 29.244
/// §8.2.22 and table 7.5.3.1-1). Only the sender is held to that, because the cause is
/// worth reading without it.
fn explained(cause: Cause, element: Option<u16>, rule: Option<FailedRuleId>) -> Result<(), Fault> {
    let named = matches!(
        cause,
        Cause::MandatoryIeMissing | Cause::ConditionalIeMissing | Cause::MandatoryIeIncorrect
    );
    ensure(
        !named || element.is_some(),
        Fault::conditional(40, "offending_element"),
    )?;
    ensure(
        cause != Cause::RuleCreationModificationFailure || rule.is_some(),
        Fault::conditional(114, "failed_rule"),
    )
}

/// Accepting a part needs an element that is not supported, and a peer can only do so
/// if [`CpFeatures::PSUCC`] was announced.
fn not_partial(cause: Cause) -> Result<(), Fault> {
    ensure(
        cause != Cause::RequestPartiallyAccepted,
        Fault::incorrect(19, "cause"),
    )
}

impl Conditions for AssociationSetupResponse {
    fn check(&self) -> Result<(), Fault> {
        ensure(
            !self.cause.is_accepted() || self.started.is_some(),
            Fault::mandatory(96, "started"),
        )
    }
}

impl Conditions for NodeReportRequest {
    fn check(&self) -> Result<(), Fault> {
        ensure(
            !self.kind.contains(NodeReportType::UPFR) || self.failed_paths.is_some(),
            Fault::conditional(102, "failed_paths"),
        )?;
        ensure(
            !self.kind.contains(NodeReportType::UPRR) || self.recovered_paths.is_some(),
            Fault::conditional(187, "recovered_paths"),
        )
    }
}

impl Conditions for NodeReportResponse {
    fn check_written(&self) -> Result<(), Fault> {
        let rule = None;
        explained(self.cause, self.offending_element, rule)
    }
}

impl Conditions for SessionEstablishmentResponse {
    fn check(&self) -> Result<(), Fault> {
        not_partial(self.cause)?;
        ensure(
            !self.cause.is_accepted() || self.up_seid.is_some(),
            Fault::conditional(57, "up_seid"),
        )
    }

    fn check_written(&self) -> Result<(), Fault> {
        explained(self.cause, self.offending_element, self.failed_rule)
    }
}

impl Conditions for SessionModificationResponse {
    fn check(&self) -> Result<(), Fault> {
        not_partial(self.cause)
    }

    fn check_written(&self) -> Result<(), Fault> {
        explained(self.cause, self.offending_element, self.failed_rule)
    }
}

impl Conditions for SessionDeletionResponse {
    fn check_written(&self) -> Result<(), Fault> {
        let rule = None;
        explained(self.cause, self.offending_element, rule)
    }
}

impl Conditions for SessionReportRequest {
    fn check(&self) -> Result<(), Fault> {
        ensure(
            !self.kind.contains(ReportType::DLDR) || self.downlink_data.is_some(),
            Fault::conditional(83, "downlink_data"),
        )?;
        ensure(
            !self.kind.contains(ReportType::USAR) || !self.usage.is_empty(),
            Fault::conditional(80, "usage"),
        )?;
        ensure(
            !self.kind.contains(ReportType::ERIR) || self.error_indication.is_some(),
            Fault::conditional(99, "error_indication"),
        )
    }
}

impl Conditions for SessionReportResponse {
    fn check_written(&self) -> Result<(), Fault> {
        let rule = None;
        explained(self.cause, self.offending_element, rule)
    }
}

/// Defines the enum of all messages from their numbers (TS 29.244 §7.3).
macro_rules! bodies {
    ($($code:literal $name:ident,)*) => {
        /// What a message says.
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum Body {
            $(#[doc = concat!("See [`", stringify!($name), "`].")] $name(Box<$name>),)*
        }

        impl Body {
            /// Name of the message in this module, for logs.
            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    $(Self::$name(_) => stringify!($name),)*
                }
            }

            /// Number of the message type (TS 29.244 §7.3).
            #[must_use]
            pub const fn message_type(&self) -> u8 {
                match self {
                    $(Self::$name(_) => $code,)*
                }
            }

            /// `None` if the type is unknown.
            pub(super) fn read(
                message_type: u8,
                octets: &[u8],
                notes: &mut Notes,
            ) -> Option<Result<Self, Fault>> {
                Some(match message_type {
                    $($code => $name::read(octets, notes).map(Self::from),)*
                    _ => return None,
                })
            }

            pub(super) fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
                match self {
                    $(Self::$name(message) => message.write(to),)*
                }
            }
        }

        $(impl From<$name> for Body {
            fn from(message: $name) -> Self {
                Self::$name(Box::new(message))
            }
        })*
    };
}

bodies! {
    1 HeartbeatRequest,
    2 HeartbeatResponse,
    5 AssociationSetupRequest,
    6 AssociationSetupResponse,
    7 AssociationUpdateRequest,
    8 AssociationUpdateResponse,
    9 AssociationReleaseRequest,
    10 AssociationReleaseResponse,
    11 VersionNotSupportedResponse,
    12 NodeReportRequest,
    13 NodeReportResponse,
    50 SessionEstablishmentRequest,
    51 SessionEstablishmentResponse,
    52 SessionModificationRequest,
    53 SessionModificationResponse,
    54 SessionDeletionRequest,
    55 SessionDeletionResponse,
    56 SessionReportRequest,
    57 SessionReportResponse,
}

impl Body {
    /// Whether the message is an answer.
    #[must_use]
    pub const fn is_response(&self) -> bool {
        is_response(self.message_type())
    }

    /// The answer to a request of this type that cannot be read. `None` for a type
    /// that has no such answer.
    pub(super) fn rejection(
        message_type: u8,
        node: &NodeId,
        cause: Cause,
        offending_element: Option<u16>,
    ) -> Option<Self> {
        let node = node.clone();
        Some(match message_type {
            5 => AssociationSetupResponse {
                node,
                cause,
                started: None,
                up_features: UpFeatures::default(),
                cp_features: CpFeatures::default(),
            }
            .into(),
            7 => AssociationUpdateResponse {
                node,
                cause,
                up_features: None,
                cp_features: None,
            }
            .into(),
            9 => AssociationReleaseResponse { node, cause }.into(),
            12 => NodeReportResponse {
                node,
                cause,
                offending_element,
            }
            .into(),
            50 => SessionEstablishmentResponse {
                node,
                cause,
                offending_element,
                up_seid: None,
                created_pdrs: Vec::new(),
                failed_rule: None,
                overload: None,
            }
            .into(),
            52 => SessionModificationResponse {
                cause,
                offending_element,
                created_pdrs: Vec::new(),
                usage: Vec::new(),
                failed_rule: None,
                more_reports: None,
                overload: None,
            }
            .into(),
            54 => SessionDeletionResponse {
                cause,
                offending_element,
                usage: Vec::new(),
                more_reports: None,
                overload: None,
                flags: DeletionResponseFlags::default(),
            }
            .into(),
            56 => SessionReportResponse {
                cause,
                offending_element,
                update_bar: None,
                flags: ReportResponseFlags::default(),
            }
            .into(),
            _ => return None,
        })
    }
}

/// Whether messages of this type are answers (TS 29.244 §7.3).
pub(super) const fn is_response(message_type: u8) -> bool {
    matches!(message_type, 2 | 6 | 8 | 10 | 11 | 13 | 51 | 53 | 55 | 57)
}

/// Whether a response of this type can answer a request of that type (TS 29.244 §7.3).
/// The refusal of the version of the protocol answers any.
pub(super) const fn answers(response: u8, request: u8) -> bool {
    response == 11 || response == request + 1
}

/// Whether messages of this type are about one session (TS 29.244 §7.3).
pub(super) const fn is_about_session(message_type: u8) -> bool {
    message_type >= 50
}
