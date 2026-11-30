//! Job-validation extension to TDP (`docs/sv2-job-validation.md` §3–5):
//! the `SetupConnection` flag, the `ProposeTemplate` request and its two
//! replies, and the `ProvideMissingTransactions` pair a Job Declarator
//! Server relays between this TP and its JDC.

use binary_sv2::{Deserialize, Seq064K, Serialize, Str0255, B016M, B064K, U256};

/// `SetupConnection.flags` bit 0: the client intends to send
/// [`ProposeTemplate`]. The only TDP flag this TP accepts.
#[doc(hidden)]
pub const REQUIRES_JOB_VALIDATION: u32 = 1 << 0;

#[doc(hidden)]
pub const MESSAGE_TYPE_PROPOSE_TEMPLATE: u8 = 0x77;
#[doc(hidden)]
pub const MESSAGE_TYPE_PROVIDE_MISSING_TRANSACTIONS: u8 = 0x78;
#[doc(hidden)]
pub const MESSAGE_TYPE_PROPOSE_TEMPLATE_SUCCESS: u8 = 0x79;
#[doc(hidden)]
pub const MESSAGE_TYPE_PROPOSE_TEMPLATE_ERROR: u8 = 0x7a;
#[doc(hidden)]
pub const MESSAGE_TYPE_PROVIDE_MISSING_TRANSACTIONS_SUCCESS: u8 = 0x7b;

/// Client → TP: is this custom job a consensus-valid block on the TP tip?
/// The `DeclareMiningJob` subset a node needs, relayed unchanged: the
/// coinbase split around the extranonce and the declared wtxids. Carries no
/// transactions; the TP asks for the ones it lacks with
/// [`ProvideMissingTransactions`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProposeTemplate<'decoder> {
    pub request_id: u32,
    pub version: u32,
    pub coinbase_tx_prefix: B064K<'decoder>,
    pub coinbase_tx_suffix: B064K<'decoder>,
    pub wtxid_list: Seq064K<'decoder, U256<'decoder>>,
    /// Opaque to the TP (TDP 7.6 semantics belong to the Pool).
    pub excess_data: B064K<'decoder>,
}

/// TP → client: 0-indexed positions in `wtxid_list` the TP cannot resolve.
/// The layout of JDP 6.4.7, so a JDS copies the payload to its JDC.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProvideMissingTransactions<'decoder> {
    pub request_id: u32,
    pub unknown_tx_position_list: Seq064K<'decoder, u16>,
}

/// Client → TP: the transactions a [`ProvideMissingTransactions`] asked
/// for, in that order. The layout of JDP 6.4.8, copied from the JDC.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProvideMissingTransactionsSuccess<'decoder> {
    pub request_id: u32,
    pub transaction_list: Seq064K<'decoder, B016M<'decoder>>,
}

/// TP → client: the job is valid on the tip `prev_hash` and retained under
/// `template_id`, which shares the `NewTemplate.template_id` namespace.
/// `fees` is the fee total of the declared transactions as the node's
/// validation computed it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProposeTemplateSuccess<'decoder> {
    pub request_id: u32,
    pub template_id: u64,
    pub prev_hash: U256<'decoder>,
    pub fees: u64,
}

/// TP → client: the job was not validated.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct ProposeTemplateError<'decoder> {
    pub request_id: u32,
    pub error_code: Str0255<'decoder>,
    pub error_details: B064K<'decoder>,
}
