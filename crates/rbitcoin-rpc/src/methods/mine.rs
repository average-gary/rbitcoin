use super::asm::{script_asm, SighashAsm};
use super::descriptor::{bare_multisig, infer_descriptor, p2pk_key};
use super::*;
use bitcoin::consensus::encode::serialize_hex;
use bitcoin::hashes::Hash;
use bitcoin::key::PublicKey;
use bitcoin::script::Builder;
use bitcoin::{Address, Block, BlockHash, Network as BtcNetwork, ScriptBuf, Transaction, Txid};
use rbitcoin_consensus::versionbits::ThresholdState;
use rbitcoin_net::Selected;
use rbitcoin_primitives::{Height, Network};

use serde_json::{json, Value};
use std::str::FromStr;
#[cfg(debug_assertions)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub fn require_regtest(ctx: &RpcContext, method: &str) -> Result<(), Value> {
    if ctx.network != Network::Regtest {
        return Err(rpc_error(ERR_MISC, format!("{method} is regtest only")));
    }
    Ok(())
}

/// Regtest, or signet whose challenge is exactly `OP_TRUE` (mine-on-demand).
#[doc(hidden)]
pub fn allow_local_miner(ctx: &RpcContext) -> bool {
    if ctx.network == Network::Regtest {
        return true;
    }
    ctx.network == Network::Signet
        && ctx
            .chain
            .params
            .signet_challenge
            .as_ref()
            .is_some_and(|s| s.as_bytes() == [rbitcoin_primitives::OP_TRUE])
}

pub fn require_regtest_miner<'a>(
    ctx: &'a RpcContext,
    method: &str,
) -> Result<&'a dyn RpcRegtest, Value> {
    if !allow_local_miner(ctx) {
        return Err(rpc_error(ERR_MISC, format!("{method} is regtest only")));
    }
    ctx.regtest
        .as_deref()
        .ok_or_else(|| rpc_error(ERR_MISC, format!("{method} requires a live chain hub")))
}

pub fn rpc_btc_network(n: Network) -> BtcNetwork {
    match n {
        Network::Mainnet => BtcNetwork::Bitcoin,
        Network::Testnet => BtcNetwork::Testnet,
        Network::Signet => BtcNetwork::Signet,
        Network::Testnet4 | Network::Testnet5 => BtcNetwork::Testnet4,
        Network::Regtest => BtcNetwork::Regtest,
    }
}

/// Core `ScriptToUniv` with `hex`.
pub fn script_pubkey_json(script: &bitcoin::Script, network: BtcNetwork) -> Value {
    let mut obj = script_json(script, network);
    obj["hex"] = json!(rbitcoin_primitives::hex_encode(script.as_bytes()));
    obj
}

/// Core `ScriptToUniv` without `hex`, as `decodescript` prints its input.
pub fn script_json(script: &bitcoin::Script, network: BtcNetwork) -> Value {
    let mut obj = json!({
        "asm": script_asm(script, SighashAsm::Hex),
        "type": TxoutType::of(script).name(),
        "desc": infer_descriptor(script, network),
    });
    if let Ok(addr) = Address::from_script(script, network) {
        obj["address"] = json!(addr.to_string());
    }
    obj
}

/// Core `TxoutType`, as `Solver` picks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxoutType {
    NonStandard,
    PubKey,
    PubKeyHash,
    ScriptHash,
    Multisig,
    NullData,
    WitnessV0KeyHash,
    WitnessV0ScriptHash,
    WitnessV1Taproot,
    WitnessUnknown,
    Anchor,
}

impl TxoutType {
    pub fn of(script: &bitcoin::Script) -> Self {
        if script.is_p2pkh() {
            Self::PubKeyHash
        } else if script.is_p2sh() {
            Self::ScriptHash
        } else if script.is_p2wpkh() {
            Self::WitnessV0KeyHash
        } else if script.is_p2wsh() {
            Self::WitnessV0ScriptHash
        } else if script.is_p2tr() {
            Self::WitnessV1Taproot
        } else if is_p2anchor(script) {
            Self::Anchor
        } else if let Some(version) = script.witness_version() {
            if version == bitcoin::WitnessVersion::V0 {
                Self::NonStandard
            } else {
                Self::WitnessUnknown
            }
        } else if script.is_op_return()
            && bitcoin::Script::from_bytes(&script.as_bytes()[1..]).is_push_only()
        {
            Self::NullData
        } else if p2pk_key(script).is_some() {
            Self::PubKey
        } else if bare_multisig(script).is_some() {
            Self::Multisig
        } else {
            Self::NonStandard
        }
    }

    /// Core `GetTxnOutputType`.
    pub fn name(self) -> &'static str {
        match self {
            Self::NonStandard => "nonstandard",
            Self::PubKey => "pubkey",
            Self::PubKeyHash => "pubkeyhash",
            Self::ScriptHash => "scripthash",
            Self::Multisig => "multisig",
            Self::NullData => "nulldata",
            Self::WitnessV0KeyHash => "witness_v0_keyhash",
            Self::WitnessV0ScriptHash => "witness_v0_scripthash",
            Self::WitnessV1Taproot => "witness_v1_taproot",
            Self::WitnessUnknown => "witness_unknown",
            Self::Anchor => "anchor",
        }
    }
}

#[doc(hidden)]
pub fn is_p2anchor(script: &bitcoin::Script) -> bool {
    let b = script.as_bytes();
    b == rbitcoin_primitives::P2A_SCRIPT
}

pub fn decode_output_script(ctx: &RpcContext, s: &str) -> Result<ScriptBuf, Value> {
    let btc_net = rpc_btc_network(ctx.network);
    if let Some(a) = parse_address(s) {
        match a.require_network(btc_net) {
            Ok(addr) => return Ok(addr.script_pubkey()),
            Err(_) => {
                return Err(rpc_error(ERR_INVALID_ADDRESS_OR_KEY, "Invalid address"));
            }
        }
    }
    let bytes = rbitcoin_primitives::hex_decode(s).map_err(|e| {
        rpc_error(
            ERR_INVALID_PARAMS,
            format!("output must be an address or hex script: {e}"),
        )
    })?;
    Ok(ScriptBuf::from_bytes(bytes))
}

pub fn hashes_json(hashes: &[BlockHash]) -> Value {
    json!(hashes.iter().map(|h| h.to_string()).collect::<Vec<_>>())
}

fn mempool_block_txs_for(
    chain: &rbitcoin_net::ChainHub,
    mempool: &rbitcoin_net::MempoolHub,
) -> Vec<(Arc<Transaction>, Selected)> {
    let min = chain.block_min_tx_fee_sat_kvb();
    mempool.select_block_template(mempool.template_budget(min))
}

pub fn mempool_block_txs(ctx: &RpcContext) -> Vec<(Arc<Transaction>, Selected)> {
    mempool_block_txs_for(&ctx.chain, &ctx.mempool)
}

pub async fn generate_with_mempool_async(
    ctx: &RpcContext,
    nblocks: u32,
    script: ScriptBuf,
) -> Result<Value, Value> {
    let chain = Arc::clone(&ctx.chain);
    if nblocks == 0 {
        return Ok(hashes_json(&[]));
    }
    let mined = if matches!(ctx.pool_listing(), PoolListing::Downloading) {
        chain
            .generate_to_script_for_rpc_async(nblocks, script, Vec::new(), true)
            .await
    } else {
        chain.generate_pool_for_rpc_async(nblocks, script).await
    };
    let hashes = mined.map_err(|e| generate_error(&submit_reject_reason(&e)))?;
    Ok(hashes_json(&hashes))
}

pub async fn generate_async(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    params.reject_unknown(&["nblocks", "maxtries"])?;
    if params.get(0, "nblocks").is_none() {
        return Err(rpc_error(ERR_METHOD_NOT_FOUND, GENERATE_REPLACED));
    }
    let _miner = require_regtest_miner(ctx, "generate")?;
    let nblocks = generate_count(params, "nblocks")?;
    let _maxtries = params.opt_u64(1, "maxtries")?;
    let script = ScriptBuf::from_bytes(vec![rbitcoin_primitives::OP_TRUE]);
    generate_with_mempool_async(ctx, nblocks, script).await
}

pub async fn generatetoaddress_async(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    params.reject_unknown(&["nblocks", "address", "maxtries"])?;
    let _miner = require_regtest_miner(ctx, "generatetoaddress")?;
    let nblocks = generate_count(params, "nblocks")?;
    let addr = params.req_str(1, "address")?;
    let _maxtries = params.opt_u64(2, "maxtries")?;
    let script = decode_output_script(ctx, addr)?;
    generate_with_mempool_async(ctx, nblocks, script).await
}

pub async fn generatetodescriptor_async(
    ctx: &RpcContext,
    params: &RpcParams,
) -> Result<Value, Value> {
    params.reject_unknown(&["num_blocks", "descriptor", "maxtries"])?;
    let _miner = require_regtest_miner(ctx, "generatetodescriptor")?;
    let nblocks = generate_count(params, "num_blocks")?;
    let desc = params.req_str(1, "descriptor")?;
    let _maxtries = params.opt_u64(2, "maxtries")?;
    let script = parse_output_descriptor(ctx, desc)?;
    generate_with_mempool_async(ctx, nblocks, script).await
}

pub async fn generateblock_async(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    params.reject_unknown(&["output", "transactions", "submit"])?;
    let miner_name = "generateblock";
    let _miner = require_regtest_miner(ctx, miner_name)?;
    let output = params.req_str(0, "output")?.to_string();
    let script = parse_generateblock_output(ctx, &output)?;
    let submit = params.opt_bool(2, "submit")?.unwrap_or(true);
    let tx_params = params.get(1, "transactions").cloned();
    let mempool = Arc::clone(&ctx.mempool);
    let chain = Arc::clone(&ctx.chain);
    let extra = rbitcoin_net::off_pool(move || -> Result<Vec<Transaction>, Value> {
        let Some(v) = tx_params else {
            return Err(rpc_error(ERR_INVALID_PARAMS, "transactions required"));
        };
        let Some(arr) = v.as_array() else {
            return Err(rpc_error(ERR_INVALID_PARAMS, "transactions must be an array"));
        };
        let mut extra = Vec::new();
        for v in arr {
            let s = v.as_str().ok_or_else(|| {
                rpc_error(ERR_INVALID_PARAMS, "transactions entries must be hex or txid")
            })?;
            // Core: 64-hex → Txid::FromHex first; miss → not in mempool (-5).
            if s.len() == 64 {
                if let Ok(tid) = parse_hash32_display(s) {
                    let txid = Txid::from_byte_array(tid);
                    if let Some(tx) = mempool.get_tx(&txid) {
                        extra.push(tx);
                        continue;
                    }
                    return Err(rpc_error(
                        ERR_INVALID_ADDRESS_OR_KEY,
                        format!("Transaction {s} not in mempool."),
                    ));
                }
            }
            match decode_tx_hex(s) {
                Some(tx) => extra.push(tx),
                None => {
                    return Err(rpc_error(
                        ERR_DESERIALIZATION,
                        format!(
                            "Transaction decode failed for {s}. Make sure the tx has at least one input."
                        ),
                    ));
                }
            }
        }
        Ok(extra)
    })
    .await?;
    // Core assembles an empty block (`use_mempool = false`) before it adds
    // the given transactions. A rejected list returns above and must not
    // replace the last assembly.
    chain.note_block_assembled(0, 0);
    if !submit {
        chain
            .ensure_genesis_async()
            .await
            .map_err(|e| rpc_error(ERR_MISC, e.to_string()))?;
        return rbitcoin_net::off_pool_budgeted(move || {
            let block = chain
                .assemble_block_to_script(script, extra)
                .map_err(|e| generateblock_validity_error(&submit_reject_reason(&e)))?;
            Ok(json!({
                "hash": block.block_hash().to_string(),
                "hex": serialize_hex(&block),
            }))
        })
        .await;
    }
    let extra_for_err = extra.clone();
    let hashes = chain
        .generate_to_script_for_rpc_async(1, script, extra, false)
        .await
        .map_err(|e| {
            generateblock_missing_input_error(&submit_reject_reason(&e), &extra_for_err)
        })?;
    let hash = hashes
        .first()
        .ok_or_else(|| rpc_error(ERR_MISC, "generateblock produced no block"))?;
    Ok(json!({ "hash": hash.to_string() }))
}

/// Core reads the count with `getInt<int>`, and `generateBlocks` mines
/// nothing for a count at or below zero.
fn generate_count(params: &RpcParams, name: &str) -> Result<u32, Value> {
    Ok(params.req_core_int::<i32>(0, name)?.max(0) as u32)
}

/// Core `generateblock` after `TestBlockValidity`: `-25 TestBlockValidity failed: <reason>`.
///
/// A single submitted transaction whose inputs are not coins names that
/// transaction. Core's `CheckTxInputs` clause is the functional proxy's,
/// not this message.
#[doc(hidden)]
fn generateblock_missing_input_error(e: &str, extra: &[Transaction]) -> Value {
    let s = e.strip_prefix("consensus: ").unwrap_or(e);
    if extra.len() == 1 && s.contains("bad-txns-inputs-missingorspent") {
        let txid = extra[0].compute_txid();
        return rpc_error(
            ERR_VERIFY_ERROR,
            format!(
                "TestBlockValidity failed: bad-txns-inputs-missingorspent in transaction {txid}"
            ),
        );
    }
    generateblock_validity_error(e)
}

/// Core `CreateNewBlock`'s `TestBlockValidity` refusal of a block time past
/// the future limit (bitcoin/bitcoin#36192). Every template and generate RPC
/// returns it as `-1`.
const CREATE_TIME_TOO_NEW: &str =
    "TestBlockValidity failed: time-too-new, block timestamp too far in the future";

/// A `generate*` failure: `-1` with the reject reason, or with Core's
/// `CreateNewBlock` text when the next block's time is past the future limit.
fn generate_error(reason: &str) -> Value {
    if reason == "time-too-new" {
        return rpc_error(ERR_MISC, CREATE_TIME_TOO_NEW);
    }
    rpc_error(ERR_MISC, reason)
}

/// Core `generateblock` after `TestBlockValidity`: `-25 TestBlockValidity failed: <reason>`.
/// A time past the future limit fails earlier, in `CreateNewBlock`.
pub fn generateblock_validity_error(e: &str) -> Value {
    let s = e.strip_prefix("consensus: ").unwrap_or(e);
    let s = s.strip_prefix("protocol: ").unwrap_or(s);
    if s.contains("time-too-new") {
        return generate_error("time-too-new");
    }
    for needle in [
        "bad-txns-inputs-missingorspent",
        "bad-txns-duplicate",
        "bad-txns-nonfinal",
        "bad-txns-in-belowout",
        "bad-cb-missing",
        "bad-blk-length",
        "bad-diffbits",
        "time-too-old",
        "bad-txnmrklroot",
    ] {
        if s.contains(needle) {
            return rpc_error(
                ERR_VERIFY_ERROR,
                format!("TestBlockValidity failed: {needle}"),
            );
        }
    }
    rpc_error(ERR_VERIFY_ERROR, format!("TestBlockValidity failed: {s}"))
}

/// Core `generateblock` output: descriptor first, then address (not bare hex).
pub fn parse_generateblock_output(ctx: &RpcContext, output: &str) -> Result<ScriptBuf, Value> {
    let invalid = || {
        rpc_error(
            ERR_INVALID_ADDRESS_OR_KEY,
            "Error: Invalid address or descriptor",
        )
    };
    if output.contains('(') {
        if output.contains("/*") {
            return Err(rpc_error(
                ERR_INVALID_PARAMETER,
                "Ranged descriptor not accepted. Maybe pass through deriveaddresses first?",
            ));
        }
        if let Some(s) = parse_raw_descriptor(output) {
            return Ok(s);
        }
        if let Some(s) = parse_addr_descriptor(ctx, output) {
            return Ok(s);
        }
        if let Some(s) = parse_combo_descriptor(ctx, output) {
            return Ok(s);
        }
        if let Some(s) = parse_wrapped_multi(output) {
            return Ok(s);
        }
        let has_xpub = output.contains("tpub")
            || output.contains("xpub")
            || output.contains("tprv")
            || output.contains("xprv");
        if has_xpub && (output.contains('\'') || output.contains("h/") || output.contains("h)")) {
            return Err(rpc_error(
                ERR_INVALID_ADDRESS_OR_KEY,
                "Cannot derive script without private keys",
            ));
        }
        return Err(invalid());
    }
    let btc_net = rpc_btc_network(ctx.network);
    if let Some(a) = parse_address(output) {
        if let Ok(addr) = a.require_network(btc_net) {
            return Ok(addr.script_pubkey());
        }
    }
    Err(invalid())
}

#[doc(hidden)]
pub const GENERATE_REPLACED: &str =
    "generate\n\nhas been replaced by the -generate cli option. Refer to -help for more information.\n";

/// MiniWallet uses `raw(HEX)#checksum`. Not a full descriptor language.
pub fn parse_raw_descriptor(desc: &str) -> Option<ScriptBuf> {
    let bare = desc.split('#').next()?.trim();
    let inner = bare.strip_prefix("raw(")?.strip_suffix(")")?;
    let bytes = rbitcoin_primitives::hex_decode(inner).ok()?;
    Some(ScriptBuf::from_bytes(bytes))
}

/// `addr(bech32)#checksum` — same script as the bare address.
pub fn parse_addr_descriptor(ctx: &RpcContext, desc: &str) -> Option<ScriptBuf> {
    let bare = desc.split('#').next()?.trim();
    let inner = bare.strip_prefix("addr(")?.strip_suffix(")")?;
    decode_output_script(ctx, inner).ok()
}

/// Core `combo(pubkey)` for `generateblock`: compressed → P2WPKH, else P2PKH.
pub fn parse_combo_descriptor(ctx: &RpcContext, desc: &str) -> Option<ScriptBuf> {
    use bitcoin::key::CompressedPublicKey;
    let bare = desc.split('#').next()?.trim();
    let inner = bare.strip_prefix("combo(")?.strip_suffix(")")?;
    let pk = PublicKey::from_str(inner).ok()?;
    let btc_net = rpc_btc_network(ctx.network);
    let spk = if pk.compressed {
        let cpk = CompressedPublicKey(pk.inner);
        Address::p2wpkh(&cpk, btc_net).script_pubkey()
    } else {
        Address::p2pkh(pk, btc_net).script_pubkey()
    };
    Some(spk)
}

/// `sh(multi(...))` / `wsh(multi(...))` / `sh(wsh(multi(...)))` → scriptPubKey.
pub fn parse_wrapped_multi(desc: &str) -> Option<ScriptBuf> {
    let bare = desc.split('#').next()?.trim();
    let (wrap_sh, wrap_wsh, inner) = if let Some(rest) = bare.strip_prefix("sh(wsh(") {
        (true, true, rest.strip_suffix("))")?)
    } else if let Some(rest) = bare.strip_prefix("sh(") {
        (true, false, rest.strip_suffix(")")?)
    } else {
        let rest = bare.strip_prefix("wsh(")?;
        (false, true, rest.strip_suffix(")")?)
    };
    let multi = inner.strip_prefix("multi(")?.strip_suffix(")")?;
    let mut parts = multi.split(',');
    let nrequired: usize = parts.next()?.parse().ok()?;
    let mut pks = Vec::new();
    for p in parts {
        pks.push(PublicKey::from_str(p).ok()?);
    }
    let mut b = Builder::new().push_int(nrequired as i64);
    for pk in &pks {
        b = b.push_key(pk);
    }
    let redeem = b
        .push_int(pks.len() as i64)
        .push_opcode(bitcoin::opcodes::all::OP_CHECKMULTISIG)
        .into_script();
    let spk = if wrap_sh && wrap_wsh {
        redeem.as_script().to_p2wsh().as_script().to_p2sh()
    } else if wrap_sh {
        redeem.as_script().to_p2sh()
    } else {
        redeem.as_script().to_p2wsh()
    };
    Some(spk)
}

pub fn parse_output_descriptor(ctx: &RpcContext, desc: &str) -> Result<ScriptBuf, Value> {
    if let Some(s) = parse_raw_descriptor(desc) {
        return Ok(s);
    }
    if let Some(s) = parse_addr_descriptor(ctx, desc) {
        return Ok(s);
    }
    if let Some(s) = parse_combo_descriptor(ctx, desc) {
        return Ok(s);
    }
    if let Some(s) = parse_wrapped_multi(desc) {
        return Ok(s);
    }
    decode_output_script(ctx, desc)
}

pub fn mockscheduler(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    params.reject_unknown(&["delta_seconds"])?;
    require_regtest(ctx, "mockscheduler")?;
    let delta = params.req_u64(0, "delta_seconds")?;
    if delta > 0 {
        ctx.mempool.rebroadcast_unbroadcast();
    }
    Ok(Value::Null)
}

pub fn setmocktime(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    params.reject_unknown(&["timestamp"])?;
    require_regtest(ctx, "setmocktime")?;
    let miner = require_regtest_miner(ctx, "setmocktime")?;
    let raw = params.req(0, "timestamp")?;
    let ts = mocktime_i64(raw)?;
    miner
        .set_mock_time(ts)
        .map_err(|e| rpc_error(ERR_MISC, e))?;
    ctx.peers.set_mock_clocks(&ctx.mempool, ts as u64);
    Ok(Value::Null)
}

pub fn mocktime_i64(v: &Value) -> Result<i64, Value> {
    let n = match v {
        Value::Number(n) => n,
        _ => {
            return Err(rpc_error(
                ERR_INVALID_PARAMETER,
                "timestamp must be an integer",
            ));
        }
    };
    let i = n
        .as_i64()
        .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()));
    let Some(i) = i else {
        return Err(rpc_error(
            ERR_INVALID_PARAMETER,
            "timestamp must be an integer",
        ));
    };
    if !(0..=9_223_372_036).contains(&i) {
        return Err(rpc_error(
            ERR_INVALID_PARAMETER,
            format!("Mocktime must be in the range [0, 9223372036], not {i}."),
        ));
    }
    Ok(i)
}

const SEGWIT_RULE_REQUIRED: &str =
    r#"getblocktemplate must be called with the segwit rule set (call with {"rules": ["segwit"]})"#;
const SIGNET_RULE_REQUIRED: &str = r#"getblocktemplate must be called with the signet rule set (call with {"rules": ["segwit", "signet"]})"#;
/// Core's reply when an active deployment is not an optional rule and the
/// client did not name it. BIP 54 changes what a valid coinbase is.
const CLEANUP_RULE_REQUIRED: &str =
    "Support for 'consensuscleanup' rule requires explicit client support";

/// Core `setClientRules`: a `rules` array of strings. Anything else is no rules.
fn gbt_client_rules(req: Option<&serde_json::Map<String, Value>>) -> Result<Vec<&str>, Value> {
    let Some(rules) = req.and_then(|o| o.get("rules")).and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    rules
        .iter()
        .map(|v| {
            v.as_str().ok_or_else(|| {
                rpc_error(
                    ERR_TYPE_ERROR,
                    format!(
                        "JSON value of type {} is not of expected type string",
                        json_type_name(v)
                    ),
                )
            })
        })
        .collect()
}

/// A `getblocktemplate` request after Core's checks that come before the
/// longpoll wait.
pub enum GbtRequest<'a> {
    Proposal(Option<&'a serde_json::Map<String, Value>>),
    Template {
        rules: Vec<&'a str>,
        longpoll: Option<LongpollWant>,
    },
}

pub fn gbt_request<'a>(ctx: &RpcContext, params: &'a RpcParams) -> Result<GbtRequest<'a>, Value> {
    params.reject_unknown(&["template_request"])?;
    core_arg_types(params, &[("template_request", Some("object"))])?;
    refuse_unmaintained_template(ctx.blocksonly, &ctx.mempool)?;
    let req = params.get(0, "template_request").and_then(Value::as_object);
    let invalid_mode = || rpc_error(ERR_INVALID_PARAMETER, "Invalid mode");
    let mode = match req.and_then(|o| o.get("mode")) {
        None | Some(Value::Null) => "template",
        Some(Value::String(m)) => m.as_str(),
        Some(_) => return Err(invalid_mode()),
    };
    if mode == "proposal" {
        return Ok(GbtRequest::Proposal(req));
    }
    let rules = gbt_client_rules(req)?;
    if mode != "template" {
        return Err(invalid_mode());
    }
    // An HTTP longpoll passed these before its wait. Core does not check
    // them again after the wait.
    if matches!(ctx.network, Network::Mainnet) && !super::http_wait_satisfied() {
        if super::net::connection_count(ctx) == 0 {
            return Err(rpc_error(
                ERR_CLIENT_NOT_CONNECTED,
                "Bitcoin Core is not connected!",
            ));
        }
        if super::chain::in_ibd(ctx) {
            return Err(rpc_error(
                ERR_CLIENT_IN_INITIAL_DOWNLOAD,
                "Bitcoin Core is in initial sync and waiting for blocks...",
            ));
        }
    }
    let longpoll = match req.and_then(|o| o.get("longpollid")) {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(LongpollWant::parse(id)?),
        // Core: a non-string id waits on the current tip and counter.
        Some(_) => Some(LongpollWant::current(ctx)),
    };
    Ok(GbtRequest::Template { rules, longpoll })
}

pub(crate) fn getblocktemplate(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    let (rules, longpoll) = match gbt_request(ctx, params)? {
        GbtRequest::Proposal(req) => return gbt_proposal(ctx, req),
        GbtRequest::Template { rules, longpoll } => (rules, longpoll),
    };
    // Core answers a stop during the longpoll wait, which the HTTP server ran.
    if longpoll.is_some() && ctx.stop.load(Ordering::Relaxed) {
        return Err(rpc_error(ERR_CLIENT_NOT_CONNECTED, "Shutting down"));
    }
    let params = super::ctx_params(ctx);
    if params.signet_challenge.is_some() && !rules.contains(&"signet") {
        return Err(rpc_error(ERR_INVALID_PARAMETER, SIGNET_RULE_REQUIRED));
    }
    if !rules.contains(&"segwit") {
        return Err(rpc_error(ERR_INVALID_PARAMETER, SEGWIT_RULE_REQUIRED));
    }
    if params.enforce_bip54 && !rules.contains(&"consensuscleanup") {
        return Err(rpc_error(ERR_INVALID_PARAMETER, CLEANUP_RULE_REQUIRED));
    }
    gbt_template(ctx)
}

/// Core BIP22 `longpollid`: the watched tip and mempool update counter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongpollWant {
    /// Lowercase display hex. `None` while the template tip is stale.
    tip: Option<String>,
    updates: u32,
}

impl LongpollWant {
    /// Core `ParseHashV` on the first 64 bytes, `LocaleIndependentAtoi` on the rest.
    fn parse(id: &str) -> Result<Self, Value> {
        let bytes = id.as_bytes();
        let (head, rest) = bytes.split_at(bytes.len().min(64));
        let head_text = String::from_utf8_lossy(head);
        if head.len() != 64 {
            return Err(rpc_error(
                ERR_INVALID_PARAMETER,
                format!(
                    "longpollid must be of length 64 (not {}, for '{head_text}')",
                    head.len()
                ),
            ));
        }
        if !head.iter().all(u8::is_ascii_hexdigit) {
            return Err(rpc_error(
                ERR_INVALID_PARAMETER,
                format!("longpollid must be hexadecimal string (not '{head_text}')"),
            ));
        }
        Ok(Self {
            tip: Some(head_text.to_ascii_lowercase()),
            updates: locale_independent_atoi(rest) as u32,
        })
    }

    pub fn current(ctx: &RpcContext) -> Self {
        let updates = ctx.mempool.template_updates() as u32;
        let tip = match gbt_tip_for(&ctx.query, &ctx.mempool) {
            Ok(GbtTip::Ready(_, hex, _)) => Some(hex),
            _ => None,
        };
        Self { tip, updates }
    }

    pub fn changed(&self, ctx: &RpcContext) -> bool {
        Self::current(ctx) != *self
    }
}

/// Core `LocaleIndependentAtoi<int64_t>`: leading whitespace, one `+` or
/// `-`, then digits up to the first non-digit. Saturates; no digits is 0.
fn locale_independent_atoi(s: &[u8]) -> i64 {
    let s = &s[s
        .iter()
        .take_while(|c| b" \x0c\n\r\t\x0b".contains(c))
        .count()..];
    let s = match s {
        [b'+', b'-', ..] => return 0,
        [b'+', rest @ ..] => rest,
        _ => s,
    };
    let (negative, digits) = match s {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, s),
    };
    let mut v: i64 = 0;
    for d in digits.iter().take_while(|c| c.is_ascii_digit()) {
        let d = i64::from(d - b'0');
        let next = v.checked_mul(10).and_then(|v| {
            if negative {
                v.checked_sub(d)
            } else {
                v.checked_add(d)
            }
        });
        v = match next {
            Some(v) => v,
            None if negative => return i64::MIN,
            None => return i64::MAX,
        };
    }
    v
}

/// Where a template may build. The stripped tip wins. The query tip is only
/// a stand-in before any strip has been recorded.
enum GbtTip {
    /// `(height, display hash, bits)`.
    Ready(u32, String, u32),
    /// `template_prev` names a block that is not the header at its height.
    Stale,
}

fn anchor_of(height: u32, hash: [u8; 32], bits: u32) -> GbtTip {
    GbtTip::Ready(height, hash_hex_display(&hash), bits)
}

fn gbt_tip_for(
    query: &rbitcoin_query::Query,
    mempool: &rbitcoin_net::MempoolHub,
) -> Result<GbtTip, Value> {
    if let Some(hash) = mempool.template_prev() {
        let Some(height) = query
            .height_of_hash(&hash)
            .map_err(|e| rpc_error(ERR_MISC, e.to_string()))?
        else {
            return Ok(GbtTip::Stale);
        };
        let Some((_, rec)) = query
            .header_at_height(height)
            .map_err(|e| rpc_error(ERR_MISC, e.to_string()))?
        else {
            return Ok(GbtTip::Stale);
        };
        if rec.hash != hash {
            return Ok(GbtTip::Stale);
        }
        return Ok(anchor_of(height.0, rec.hash, rec.bits));
    }
    let Some(h) = query.tip_height() else {
        return Err(rpc_error(ERR_MISC, "no tip"));
    };
    let (_, rec) = query
        .header_at_height(h)
        .map_err(|e| rpc_error(ERR_MISC, e.to_string()))?
        .ok_or_else(|| rpc_error(ERR_MISC, "tip header missing"))?;
    Ok(anchor_of(h.0, rec.hash, rec.bits))
}

/// Core `NextEmptyBlockIndex`: the next block's time floor, its `UpdateTime`
/// time, and the work it must meet at that time. `too_new` when that time is
/// past the node's future limit, so no block on the tip is valid yet.
struct NextBlock {
    mintime: u32,
    curtime: u32,
    bits: u32,
    too_new: bool,
}

fn next_block_for(
    query: &rbitcoin_query::Query,
    chain: &rbitcoin_net::ChainHub,
    params: &rbitcoin_consensus::ChainParams,
    tip_h: u32,
    tip_bits: u32,
) -> Result<NextBlock, Value> {
    let now = chain.clock.now_secs();
    let mintime = rbitcoin_query::next_block_mintime(query, params, Height(tip_h))
        .map_err(|e| rpc_error(ERR_MISC, e.to_string()))?;
    let curtime = mintime.max(now as u32);
    let next_h = Height(tip_h.saturating_add(1));
    let bits = rbitcoin_query::expected_next_bits(query, params, next_h, curtime)
        .map(|c| c.to_consensus())
        .unwrap_or(tip_bits);
    Ok(NextBlock {
        mintime,
        curtime,
        bits,
        too_new: rbitcoin_consensus::time_too_new(curtime, now),
    })
}

fn next_block(
    ctx: &RpcContext,
    params: &rbitcoin_consensus::ChainParams,
    tip_h: u32,
    tip_bits: u32,
) -> Result<NextBlock, Value> {
    next_block_for(&ctx.query, &ctx.chain, params, tip_h, tip_bits)
}

#[cfg(debug_assertions)]
#[derive(Default)]
struct GbtRenderWait {
    entered: bool,
    release: bool,
}

/// Pauses template selection so a test can take the store permit.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub struct GbtRenderGate {
    state: std::sync::Mutex<GbtRenderWait>,
    cv: std::sync::Condvar,
}

#[cfg(debug_assertions)]
impl Default for GbtRenderGate {
    fn default() -> Self {
        Self {
            state: std::sync::Mutex::new(GbtRenderWait::default()),
            cv: std::sync::Condvar::new(),
        }
    }
}

#[cfg(debug_assertions)]
impl GbtRenderGate {
    pub fn wait_entered(&self, timeout: std::time::Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + timeout;
        while !state.entered {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            let (next, timed_out) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            state = next;
            if timed_out.timed_out() && !state.entered {
                return false;
            }
        }
        true
    }

    pub fn release(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.release = true;
        self.cv.notify_all();
    }
}

#[cfg(debug_assertions)]
static GBT_RENDER_ARMED: AtomicBool = AtomicBool::new(false);

#[cfg(debug_assertions)]
static GBT_RENDER_GATE: std::sync::Mutex<Option<Arc<GbtRenderGate>>> = std::sync::Mutex::new(None);

#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn arm_gbt_render_gate(gate: Option<Arc<GbtRenderGate>>) {
    *GBT_RENDER_GATE.lock().unwrap_or_else(|e| e.into_inner()) = gate.clone();
    GBT_RENDER_ARMED.store(gate.is_some(), Ordering::Release);
}

#[cfg(debug_assertions)]
fn wait_gbt_render_gate() {
    if !GBT_RENDER_ARMED.load(Ordering::Acquire) {
        return;
    }
    let gate = GBT_RENDER_GATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(gate) = gate else {
        return;
    };
    let mut state = gate.state.lock().unwrap_or_else(|e| e.into_inner());
    state.entered = true;
    gate.cv.notify_all();
    while !state.release {
        state = gate.cv.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

struct GbtSketch {
    prev_hex: String,
    updates: u32,
    next_h: u32,
    params: rbitcoin_consensus::ChainParams,
    pre_segwit: bool,
    legacy_scale: u64,
    deployments: Vec<rbitcoin_query::DeploymentState>,
    mintime: u32,
    curtime: u32,
    bits: u32,
    warnings: Vec<String>,
}

/// Header and version-bit reads. The caller holds the store permit on its
/// first try, and none when it starts over.
fn gbt_sketch(
    query: &rbitcoin_query::Query,
    chain: &rbitcoin_net::ChainHub,
    mempool: &rbitcoin_net::MempoolHub,
    blocksonly: bool,
    warnings: Vec<String>,
) -> Result<GbtSketch, Value> {
    refuse_unmaintained_template(blocksonly, mempool)?;
    let GbtTip::Ready(tip_h, prev_hex, tip_bits) = gbt_tip_for(query, mempool)? else {
        return Err(rpc_error(ERR_MISC, "template tip is not on the best chain"));
    };
    let updates = mempool.template_updates() as u32;
    let next_h = tip_h.saturating_add(1);
    let params = chain.params.clone();
    let pre_segwit = next_h < params.segwit_height();
    let legacy_scale = if pre_segwit { 4 } else { 1 };
    let deployments = query
        .deployment_states(&params, Height(tip_h), &parse_hash32_display(&prev_hex)?)
        .map_err(|e| rpc_error(ERR_MISC, e.to_string()))?;
    let NextBlock {
        mintime,
        curtime,
        bits,
        too_new,
    } = next_block_for(query, chain, &params, tip_h, tip_bits)?;
    // Core bitcoin/bitcoin#36192: `CreateNewBlock`'s `TestBlockValidity`
    // refuses a template the node itself would reject.
    if too_new {
        return Err(rpc_error(ERR_MISC, CREATE_TIME_TOO_NEW));
    }
    Ok(GbtSketch {
        prev_hex,
        updates,
        next_h,
        params,
        pre_segwit,
        legacy_scale,
        deployments,
        mintime,
        curtime,
        bits,
        warnings,
    })
}

fn gbt_template_inner(
    query: &rbitcoin_query::Query,
    chain: &rbitcoin_net::ChainHub,
    mempool: &rbitcoin_net::MempoolHub,
    blocksonly: bool,
    warnings: impl Fn() -> Vec<String>,
) -> Result<Value, Value> {
    // Core builds the whole template under `cs_main`. Here a block can connect
    // between the header reads and the selection, so start over when one did.
    // That is rare, and reads its few header rows without a permit.
    loop {
        let gen = mempool.template_mark_gen();
        let sketch = gbt_sketch(query, chain, mempool, blocksonly, warnings())?;
        // Selection and the transaction JSON do not read the store.
        rbitcoin_net::release_store_permit();
        #[cfg(debug_assertions)]
        wait_gbt_render_gate();
        let selected = mempool_block_txs_for(chain, mempool);
        if mempool.template_still_on(gen, &parse_hash32_display(&sketch.prev_hex)?) {
            return gbt_render(chain, sketch, selected);
        }
    }
}

pub fn gbt_template(ctx: &RpcContext) -> Result<Value, Value> {
    gbt_template_inner(&ctx.query, &ctx.chain, &ctx.mempool, ctx.blocksonly, || {
        rpc_warnings(ctx)
    })
}

/// Build a block template directly from the node's chain and mempool hubs
/// (Esplora internal block-template route without constructing an `RpcContext`).
pub fn gbt_template_from_hub(
    chain: &rbitcoin_net::ChainHub,
    mempool: &rbitcoin_net::MempoolHub,
    network: Network,
    blocksonly: bool,
) -> Result<Value, Value> {
    let warnings =
        || rbitcoin_net::versionbit_warning_strings(chain.query.as_ref(), network, &chain.params);
    gbt_template_inner(&chain.query, chain, mempool, blocksonly, warnings)
}

/// A per-template position index trades one hash table entry per selected
/// transaction for a single lookup per input when rendering `depends`.
fn gbt_render(
    chain: &rbitcoin_net::ChainHub,
    sketch: GbtSketch,
    selected: Vec<(Arc<Transaction>, Selected)>,
) -> Result<Value, Value> {
    let GbtSketch {
        prev_hex,
        updates,
        next_h,
        params,
        pre_segwit,
        legacy_scale,
        deployments,
        mintime,
        curtime,
        bits,
        warnings,
    } = sketch;
    let mut fees = 0u64;
    let mut tx_json = Vec::with_capacity(selected.len());
    let mut positions = std::collections::HashMap::with_capacity(selected.len());
    for (i, (_, sel)) in selected.iter().enumerate() {
        positions.entry(sel.txid).or_insert(i as u64 + 1);
    }
    for (tx, sel) in &selected {
        fees = fees.saturating_add(sel.fee_sat);
        let mut depends = Vec::new();
        for inp in &tx.input {
            if let Some(&pos) = positions.get(&inp.previous_output.txid) {
                depends.push(pos);
            }
        }
        tx_json.push(json!({
            "data": serialize_hex(tx),
            "txid": sel.txid.to_string(),
            "hash": tx.compute_wtxid().to_string(),
            "depends": depends,
            "fee": sel.fee_sat,
            "sigops": sel.sigop_cost / legacy_scale,
            "weight": tx.weight().to_wu(),
        }));
    }
    let subsidy = rbitcoin_consensus::block_subsidy(next_h, &params) as u64;
    let longpollid = format!("{prev_hex}{updates}");
    let target = bitcoin::Target::from_compact(bitcoin::CompactTarget::from_consensus(bits));
    let weight = selected.iter().map(|(tx, _)| tx.weight().to_wu()).sum();
    chain.note_block_assembled(weight, selected.len());
    let wtxids = selected
        .iter()
        .map(|(tx, _)| tx.compute_wtxid().to_byte_array());
    let witness_commit = rbitcoin_consensus::witness_commitment_script(wtxids, &[0u8; 32]);
    let mut rules = vec!["csv"];
    if !pre_segwit {
        rules.extend(["!segwit", "taproot"]);
    }
    if params.signet_challenge.is_some() {
        rules.push("!signet");
    }
    if params.enforce_bip54 {
        rules.push("!consensuscleanup");
    }
    let mut vbavailable = serde_json::Map::new();
    let mut version = chain.gbt_block_version(&deployments);
    for d in &deployments {
        match d.state {
            ThresholdState::Started => {
                vbavailable.insert(d.id.name().into(), json!(d.bit));
            }
            ThresholdState::LockedIn => {
                version |= 1 << d.bit;
                vbavailable.insert(d.id.name().into(), json!(d.bit));
            }
            ThresholdState::Active => rules.push(d.id.name()),
            ThresholdState::Defined | ThresholdState::Failed => {}
        }
    }
    let mut template = json!({
        "capabilities": ["proposal"],
        "version": version,
        "rules": rules,
        "vbavailable": vbavailable,
        "vbrequired": 0,
        "previousblockhash": prev_hex,
        "transactions": tx_json,
        "coinbaseaux": {},
        "coinbasevalue": subsidy.saturating_add(fees),
        "longpollid": longpollid,
        "target": format!("{target:064x}"),
        "mintime": mintime,
        "mutable": ["time", "transactions", "prevblock"],
        "noncerange": "00000000ffffffff",
        "sigoplimit": rbitcoin_consensus::block::MAX_BLOCK_SIGOPS_COST / legacy_scale,
        "sizelimit": 4_000_000 / legacy_scale,
        "curtime": curtime,
        "bits": format!("{bits:08x}"),
        "height": next_h,
        "default_witness_commitment": rbitcoin_primitives::hex_encode(&witness_commit),
    });
    if !pre_segwit {
        template["weightlimit"] = json!(4_000_000);
    }
    if let Some(challenge) = &params.signet_challenge {
        template["signet_challenge"] = json!(rbitcoin_primitives::hex_encode(challenge.as_bytes()));
    }
    if !warnings.is_empty() {
        template["warnings"] = json!(warnings);
    }
    Ok(template)
}

pub fn gbt_proposal(
    ctx: &RpcContext,
    req: Option<&serde_json::Map<String, Value>>,
) -> Result<Value, Value> {
    let data = req
        .and_then(|o| o.get("data"))
        .and_then(Value::as_str)
        .ok_or_else(|| rpc_error(ERR_TYPE_ERROR, "Missing data String key for proposal"))?;
    let block = decode_block_hex(data)?;
    if let Some(known) = proposal_duplicate(ctx, &block.block_hash())? {
        return Ok(json!(known));
    }
    match gbt_check_proposal(ctx, &block) {
        Ok(()) => Ok(Value::Null),
        Err(s) => Ok(json!(s)),
    }
}

/// Core's block-index lookup before a proposal is checked. A block connected
/// now, or connected and then reorged off by this process, is `duplicate`
/// (Core `BLOCK_VALID_SCRIPTS`). The mark is not kept across a restart, so
/// such a block is then `duplicate-inconclusive`, like any other known header.
fn proposal_duplicate(ctx: &RpcContext, hash: &BlockHash) -> Result<Option<&'static str>, Value> {
    let bytes = hash.to_byte_array();
    let connected = ctx
        .query
        .height_of_hash(&bytes)
        .map_err(|e| rpc_error(ERR_MISC, e.to_string()))?
        .is_some();
    if connected {
        return Ok(Some("duplicate"));
    }
    if ctx.chain.is_block_invalid(hash) {
        return Ok(Some("duplicate-invalid"));
    }
    if ctx.query.was_disconnected(&bytes) {
        return Ok(Some("duplicate"));
    }
    let known =
        ctx.chain.stored_header_height(hash).is_some() || ctx.chain.held_body(hash).is_some();
    Ok(known.then_some("duplicate-inconclusive"))
}

/// Core `TestBlockValidity` for GBT proposal: no PoW, no UTXO write.
pub fn gbt_check_proposal(ctx: &RpcContext, block: &Block) -> Result<(), String> {
    ctx.chain
        .check_block_proposal(block)
        .map(|_fees| ())
        .map_err(|e| e.to_string())
}

/// Core `getmininginfo`. `blocks`, `bestblockhash`, `bits`, `next`, and
/// `networkhashps` describe one tip, as Core's under `cs_main`.
pub fn getmininginfo(ctx: &RpcContext) -> Result<Value, Value> {
    let (view, rec, (next, hashps)) = ctx.pinned_chain_read(|view, rec| {
        let next = next_block(ctx, &super::ctx_params(ctx), view.height.0, rec.bits)?;
        let at = i32::try_from(view.height.0).unwrap_or(-1);
        let hashps = network_hash_ps(ctx, 120, at).unwrap_or(0.0);
        Ok((next, hashps))
    })?;
    let tip = view.height;
    let pooledtx = ctx.mempool.live_count();
    let work = |bits: u32| {
        let target = bitcoin::Target::from_compact(bitcoin::CompactTarget::from_consensus(bits));
        (
            format!("{bits:08x}"),
            format!("{target:064x}"),
            core_f64_json(difficulty_from_bits(bits)),
        )
    };
    let (bits, target, difficulty) = work(rec.bits);
    let (next_bits, next_target, next_difficulty) = work(next.bits);
    let mut m = serde_json::Map::new();
    m.insert("blocks".into(), json!(tip.0));
    m.insert("bestblockhash".into(), json!(hash_hex_display(&rec.hash)));
    if let Some((weight, txs)) = ctx.chain.last_block_assembled() {
        m.insert("currentblockweight".into(), json!(weight));
        m.insert("currentblocktx".into(), json!(txs));
    }
    m.insert("difficulty".into(), difficulty);
    m.insert("networkhashps".into(), core_f64_json(hashps));
    m.insert("pooledtx".into(), json!(pooledtx));
    let min_sat = ctx.chain.block_min_tx_fee_sat_kvb();
    m.insert("blockmintxfee".into(), sat_btc_json(min_sat as i64));
    m.insert("chain".into(), json!(chain_name(ctx.network)));
    if let Some(challenge) = super::chain::signet_challenge_hex(ctx) {
        m.insert("signet_challenge".into(), json!(challenge));
    }
    m.insert("bits".into(), json!(bits));
    m.insert("target".into(), json!(target));
    m.insert(
        "next".into(),
        json!({
            "height": tip.0.saturating_add(1),
            "bits": next_bits,
            "target": next_target,
            "difficulty": next_difficulty,
        }),
    );
    m.insert("warnings".into(), json!(rpc_warnings(ctx)));
    Ok(Value::Object(m))
}

pub fn getnetworkhashps(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    params.reject_unknown(&["nblocks", "height"])?;
    core_arg_types(
        params,
        &[("nblocks", Some("number")), ("height", Some("number"))],
    )?;
    let nblocks = params.opt_core_int(0, "nblocks")?.unwrap_or(120);
    let height = params.opt_core_int(1, "height")?.unwrap_or(-1);
    Ok(json!(network_hash_ps(ctx, nblocks, height)?))
}

#[doc(hidden)]
pub fn work_to_f64(w: bitcoin::Work) -> f64 {
    w.to_be_bytes()
        .iter()
        .fold(0.0, |a, b| a * 256.0 + f64::from(*b))
}

#[doc(hidden)]
pub fn work_through(ctx: &RpcContext, height: u32) -> bitcoin::Work {
    super::chain::work_through_height(ctx, Height(height))
}

/// Core v32.1 `GetNetworkHashPS`.
pub fn network_hash_ps(ctx: &RpcContext, nblocks: i32, height: i32) -> Result<f64, Value> {
    let window = u32::try_from(nblocks).ok().filter(|n| *n != 0);
    if window.is_none() && nblocks != -1 {
        return Err(rpc_error(
            ERR_INVALID_PARAMETER,
            "Invalid nblocks. Must be a positive number or -1.",
        ));
    }
    let tip = ctx.query.tip_height().map_or(0, |h| h.0);
    let end = match u32::try_from(height) {
        Ok(h) if h <= tip => h,
        Err(_) if height == -1 => tip,
        _ => {
            return Err(rpc_error(
                ERR_INVALID_PARAMETER,
                "Block does not exist at specified height",
            ))
        }
    };
    if end == 0 {
        return Ok(0.0);
    }
    let interval = ctx.chain.params.difficulty_adjustment_interval();
    // The interval is 0 when a signet block time exceeds the retarget timespan.
    let since_change = || end.checked_rem(interval).unwrap_or(end) + 1;
    let start = end.saturating_sub(window.unwrap_or_else(since_change));
    let mut min_time = u32::MAX;
    let mut max_time = 0u32;
    for h in start..=end {
        let Some(t) = header_time(ctx, h) else {
            continue;
        };
        min_time = min_time.min(t);
        max_time = max_time.max(t);
    }
    if min_time == u32::MAX {
        return Ok(0.0);
    }
    if min_time == max_time {
        return Ok(0.0);
    }
    let work = work_to_f64(work_through(ctx, end)) - work_to_f64(work_through(ctx, start));
    let dt = f64::from(max_time - min_time);
    Ok(work / dt)
}

pub fn header_time(ctx: &RpcContext, h: u32) -> Option<u32> {
    let (_, rec) = ctx
        .query
        .header_at_height(rbitcoin_primitives::Height(h))
        .ok()
        .flatten()?;
    Some(rec.timestamp)
}

/// Core `UpdateUncommittedBlockStructures`: a coinbase that commits to
/// witnesses but carries no witness gets the 32 zero bytes, once segwit is
/// active for this block. Mining software may leave it out.
#[doc(hidden)]
pub fn fill_witness_reserved_value(hub: &rbitcoin_net::ChainHub, block: &mut Block) {
    let segwit = hub
        .stored_header_height(&block.header.prev_blockhash)
        .is_some_and(|h| hub.params.segwit_active_at(h.saturating_add(1)));
    let Some(coinbase) = block.txdata.first_mut() else {
        return;
    };
    if !segwit
        || rbitcoin_consensus::witness_commitment_vout_index(coinbase).is_none()
        || coinbase.input.iter().any(|i| !i.witness.is_empty())
    {
        return;
    }
    if let Some(input) = coinbase.input.first_mut() {
        input.witness = bitcoin::Witness::from_slice(&[[0u8; 32]]);
    }
}

enum SubmitPrep {
    Done(SubmitBlockOutcome),
    /// Core `AcceptBlock` checks passed. Ready to relay and connect.
    Ready {
        block: Block,
        already_held: bool,
        /// False when the parent was not found, so no body rule ran (not
        /// even the merkle root). Only the connect checks such a body: it is
        /// not relayed.
        body_checked: bool,
    },
}

/// Cheap `submitblock` checks, up to Core `AcceptBlock`. Separate from the
/// connect so HTTP can relay the block first and await connect off the
/// blocking pool.
fn prepare_submit(hub: &rbitcoin_net::ChainHub, mut block: Block) -> SubmitPrep {
    use bitcoin::Target;
    let hash = block.block_hash();
    if hub.is_block_invalid(&hash) {
        return SubmitPrep::Done(SubmitBlockOutcome::Rejected("duplicate-invalid".into()));
    }
    // Read before accept parks a first-time side block. A block we already
    // hold, and that still does not beat the tip, is Core's `duplicate`.
    let already_held = hub.held_body(&hash).is_some();
    let target = Target::from_compact(block.header.bits);
    if block.header.validate_pow(target).is_err() {
        return SubmitPrep::Done(SubmitBlockOutcome::Rejected("high-hash".into()));
    }
    let prev = block.header.prev_blockhash.to_byte_array();
    let prev_header = match hub.query.get_header_by_hash(&prev) {
        Ok(h) => h.is_some(),
        Err(rbitcoin_store::StoreError::NotFound) => false,
        Err(e) => {
            return SubmitPrep::Done(SubmitBlockOutcome::Error(format!("store: {e}")));
        }
    };
    let known = prev_header
        || hub
            .held_body(&bitcoin::BlockHash::from_byte_array(prev))
            .is_some();
    if !known {
        return SubmitPrep::Done(SubmitBlockOutcome::Rejected("prev-blk-not-found".into()));
    }
    // Core `AcceptBlockHeader` refuses an invalid parent before any body rule
    // and does not index the block.
    if hub.is_block_invalid(&block.header.prev_blockhash) {
        return SubmitPrep::Done(SubmitBlockOutcome::Rejected("bad-prevblk".into()));
    }
    fill_witness_reserved_value(hub, &mut block);
    match hub.check_block_on_parent(&block) {
        Err(e) if e.is_local_fault() => SubmitPrep::Done(SubmitBlockOutcome::Error(e.to_string())),
        Err(e) => SubmitPrep::Done(reject_submit(hub, &block, submit_reject_reason(&e))),
        Ok(body_checked) => {
            #[cfg(debug_assertions)]
            run_submit_hook(SubmitInputsPoint::AfterBlockChecks);
            SubmitPrep::Ready {
                block,
                already_held,
                body_checked,
            }
        }
    }
}

fn reject_submit(
    hub: &rbitcoin_net::ChainHub,
    block: &Block,
    reason: String,
) -> SubmitBlockOutcome {
    // Merkle and witness bytes are not the block hash. A coinbase-less
    // 64-byte body can be the header's inner nodes. Those reasons must
    // not stick, so a second submit of the honest body is not
    // `duplicate-invalid`. A warn-and-apply fault stays retryable for
    // the trusted session. Every other cheap consensus reason sticks.
    if submit_reason_sticks(hub, block, &reason) {
        hub.note_invalid_block(block.block_hash());
        let _ = hub.ensure_header(&block.header);
    }
    SubmitBlockOutcome::Rejected(reason)
}

fn finish_submit(
    hub: &rbitcoin_net::ChainHub,
    already_held: bool,
    block: &Block,
    result: Result<rbitcoin_net::AcceptOutcome, rbitcoin_net::NetError>,
) -> SubmitBlockOutcome {
    use rbitcoin_net::AcceptOutcome;
    let hash = block.block_hash();
    match result {
        Ok(AcceptOutcome::Accepted { .. }) => SubmitBlockOutcome::Accepted,
        Ok(AcceptOutcome::AlreadyHave) => SubmitBlockOutcome::Duplicate,
        Ok(AcceptOutcome::IgnoredWeaker) if already_held => SubmitBlockOutcome::Duplicate,
        Ok(AcceptOutcome::IgnoredWeaker) => SubmitBlockOutcome::IgnoredWeaker,
        Err(rbitcoin_net::NetError::Cancelled) => SubmitBlockOutcome::IgnoredWeaker,
        Err(rbitcoin_net::NetError::CatchUpOwnsChain) => SubmitBlockOutcome::Warmup,
        Err(e) if e.is_local_fault() => SubmitBlockOutcome::Error(e.to_string()),
        Err(e) => {
            let reason = submit_reject_reason(&e);
            if submit_reason_sticks(hub, block, &reason)
                && !(hub.query.trust_peer()
                    && rbitcoin_net::chain::accept_err_is_warn_and_apply(&e))
            {
                hub.note_invalid_block(hash);
                let _ = hub.ensure_header(&block.header);
            }
            SubmitBlockOutcome::Rejected(reason)
        }
    }
}

fn submit_outcome_json(outcome: SubmitBlockOutcome) -> Result<Value, Value> {
    match outcome {
        SubmitBlockOutcome::Accepted => Ok(Value::Null),
        SubmitBlockOutcome::Duplicate => Ok(json!("duplicate")),
        SubmitBlockOutcome::IgnoredWeaker => Ok(json!("inconclusive")),
        SubmitBlockOutcome::Rejected(reason) => Ok(json!(reason)),
        SubmitBlockOutcome::Error(msg) => Err(rpc_error(ERR_VERIFY_ERROR, msg)),
        SubmitBlockOutcome::Warmup => Err(rpc_error(
            ERR_IN_WARMUP,
            rbitcoin_net::NetError::CatchUpOwnsChain.to_string(),
        )),
    }
}

/// Hard consensus rejects stick. A mutated body, a missing or invalid parent,
/// a block that is only too far in the future, and a block older than median
/// time stay retryable. A warn-and-apply fault stays retryable while
/// `--trust-peer` is on. `bad-diffbits` sticks.
fn submit_reason_sticks(hub: &rbitcoin_net::ChainHub, block: &Block, reason: &str) -> bool {
    let prefix = !submit_reason_is_mutated(block, reason)
        && reason != "high-hash"
        && reason != "prev-blk-not-found"
        && reason != "bad-prevblk"
        && reason != "time-too-new"
        && reason != "time-too-old";
    if prefix {
        if hub.query.trust_peer() && rbitcoin_consensus::reason_is_warn_and_apply(reason) {
            return false;
        }
        return true;
    }
    false
}

/// Witness and merkle bytes are not the block hash. Caching them drops the
/// honest body for the rest of the process.
#[doc(hidden)]
pub fn submit_reason_is_mutated(block: &Block, reason: &str) -> bool {
    reason == "bad-txns-duplicate"
        || reason == "bad-txnmrklroot"
        || reason.contains("witness")
        || rbitcoin_consensus::block_mutated_without_coinbase(block)
}

/// Where a [`during_next_submit_inputs`] hook runs.
#[cfg(debug_assertions)]
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitInputsPoint {
    /// After the block checks, before the relay pick.
    AfterBlockChecks,
    /// After compact-block relay, before `accept_received_block_async`.
    BeforeConnect,
}

#[cfg(debug_assertions)]
type SubmitInputsHook = Box<dyn FnMut(SubmitInputsPoint) + Send>;

#[cfg(debug_assertions)]
thread_local! {
    static SUBMIT_INPUTS_HOOK: std::cell::RefCell<Option<SubmitInputsHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Run `f` at each [`SubmitInputsPoint`] of the next `submitblock` on this
/// thread. `submitblock_async` takes it before its first await and carries
/// it to each off-pool job that reaches a point, so a call that stops early
/// drops it.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn during_next_submit_inputs(f: impl FnMut(SubmitInputsPoint) + Send + 'static) {
    SUBMIT_INPUTS_HOOK.with(|h| *h.borrow_mut() = Some(Box::new(f)));
}

/// Run this thread's hook at `point` and keep it for the next point.
#[cfg(debug_assertions)]
fn run_submit_hook(point: SubmitInputsPoint) {
    let mut hook = take_submit_hook();
    if let Some(f) = hook.as_mut() {
        f(point);
    }
    put_submit_hook(hook);
}

/// The hook a submit carries across its awaits. Release builds carry nothing.
#[cfg(debug_assertions)]
type SubmitHookCarry = Option<SubmitInputsHook>;
#[cfg(not(debug_assertions))]
struct SubmitHookCarry;

#[cfg(debug_assertions)]
fn take_submit_hook() -> SubmitHookCarry {
    SUBMIT_INPUTS_HOOK.with(|h| h.borrow_mut().take())
}

#[cfg(not(debug_assertions))]
fn take_submit_hook() -> SubmitHookCarry {
    SubmitHookCarry
}

#[cfg(debug_assertions)]
fn put_submit_hook(hook: SubmitHookCarry) {
    SUBMIT_INPUTS_HOOK.with(|h| *h.borrow_mut() = hook);
}

#[cfg(not(debug_assertions))]
fn put_submit_hook(_: SubmitHookCarry) {}

#[doc(hidden)]
pub fn submit_reject_reason(e: &rbitcoin_net::NetError) -> String {
    if matches!(e, rbitcoin_net::NetError::UnknownParent) {
        return "prev-blk-not-found".into();
    }
    if let Some(rules) = e.consensus_rules() {
        return rbitcoin_consensus::block_reject_reason(rules);
    }
    let s = e.to_string();
    let s = s.strip_prefix("consensus: ").unwrap_or(s.as_str());
    let s = s.strip_prefix("protocol: ").unwrap_or(s);
    if s.contains("unknown parent") {
        return "prev-blk-not-found".into();
    }
    if s.contains("BadPrev") {
        return "prev-blk-not-found".into();
    }
    if s.contains("unexpected previous") {
        return "prev-blk-not-found".into();
    }
    if s.contains("pow invalid") {
        return "high-hash".into();
    }
    if s.contains("InvalidPow") {
        return "high-hash".into();
    }
    if s.contains("high-hash") {
        return "high-hash".into();
    }
    for needle in [
        "bad-txns-nonfinal",
        "bad-txns-duplicate",
        "bad-txns-inputs-missingorspent",
        "bad-txns-in-belowout",
        "bad-cb-missing",
        "bad-blk-length",
        "bad-diffbits",
        "time-too-old",
        "time-too-new",
        "bad-txnmrklroot",
    ] {
        if s.contains(needle) {
            return needle.into();
        }
    }
    s.to_string()
}

pub async fn submitblock_async(ctx: &RpcContext, params: &RpcParams) -> Result<Value, Value> {
    params.reject_unknown(&["hexdata", "dummy"])?;
    let hex = params.req_str(0, "hexdata")?.to_string();
    let chain = Arc::clone(&ctx.chain);
    let peers = Arc::clone(&ctx.peers);
    // The hook is this thread's, and the task runs on any worker.
    let hook = take_submit_hook();
    // Dropping this request must not lose the block.
    let submit = rbitcoin_net::spawn_with_store_budget(submit_block(chain, peers, hex, hook));
    rbitcoin_net::finish_join(submit.await, "submitblock")
}

async fn submit_block(
    chain: Arc<rbitcoin_net::ChainHub>,
    peers: Arc<rbitcoin_net::PeerHub>,
    hex: String,
    hook: SubmitHookCarry,
) -> Result<Value, Value> {
    let chain_prep = std::sync::Arc::clone(&chain);
    let (prepared, relay, hook) = rbitcoin_net::off_pool_budgeted(move || -> Result<_, Value> {
        let block = decode_block_hex(&hex)?;
        put_submit_hook(hook);
        let prep = prepare_submit(&chain_prep, block);
        // The peer pick can walk headers in the store, so it runs here.
        let relay = match &prep {
            SubmitPrep::Ready {
                block,
                body_checked: true,
                ..
            } => rbitcoin_net::peer::hb_relay_targets(&chain_prep, &peers, block, None),
            _ => None,
        };
        Ok((prep, relay, take_submit_hook()))
    })
    .await?;
    let outcome = match prepared {
        SubmitPrep::Done(outcome) => outcome,
        SubmitPrep::Ready {
            block,
            already_held,
            ..
        } => {
            // Core `AcceptBlock` fires `NewPoWValidBlock` here, before
            // `ConnectBlock` reads the inputs.
            let staged = match relay {
                Some((targets, height)) => {
                    rbitcoin_net::peer::hb_relay_send(&chain, &block, height, targets).await
                }
                None => None,
            };
            #[cfg(debug_assertions)]
            if let Some(mut f) = hook {
                rbitcoin_net::off_pool(move || f(SubmitInputsPoint::BeforeConnect)).await;
            }
            #[cfg(not(debug_assertions))]
            let _ = hook;
            let result = chain.accept_received_block_async(block.clone()).await;
            let chain_fin = std::sync::Arc::clone(&chain);
            rbitcoin_net::off_pool_budgeted(move || {
                if let Some(staged) = staged {
                    // The P2P rule decides for every owner of this
                    // staging. Nothing retries a submit, so its own
                    // owner goes either way.
                    if rbitcoin_net::peer::drop_servable_after_accept(
                        &chain_fin,
                        staged.hash(),
                        &result,
                    ) {
                        staged.drop_staging();
                    } else {
                        staged.release();
                    }
                }
                finish_submit(&chain_fin, already_held, &block, result)
            })
            .await
        }
    };
    submit_outcome_json(outcome)
}

/// Core `DecodeHexBlk` for `submitblock` and proposals.
pub fn decode_block_hex(hex: &str) -> Result<Block, Value> {
    rbitcoin_primitives::hex_decode(hex)
        .ok()
        .and_then(|raw| rbitcoin_consensus::wire::decode_block(&raw).ok())
        .ok_or_else(|| rpc_error(ERR_DESERIALIZATION, "Block decode failed"))
}

/// Core `DecodeHexTx` with its defaults: the witness form only. Each caller
/// words the failure as Core's method does.
pub fn decode_tx_hex(hex: &str) -> Option<Transaction> {
    rbitcoin_net::assert_light_on_reactor(hex.len(), "rpc tx decode");
    let raw = rbitcoin_primitives::hex_decode(hex).ok()?;
    rbitcoin_consensus::wire::decode_tx(&raw, false, true)
}

/// Core `sendrawtransaction` decode failure.
pub fn decode_sendraw_tx_hex(hex: &str) -> Result<Transaction, Value> {
    decode_tx_hex(hex).ok_or_else(|| {
        rpc_error(
            ERR_DESERIALIZATION,
            "TX decode failed. Make sure the tx has at least one input.",
        )
    })
}

/// Core `testmempoolaccept` and `submitpackage` decode failure.
pub fn decode_package_tx_hex(hex: &str) -> Result<Transaction, Value> {
    decode_tx_hex(hex).ok_or_else(|| {
        rpc_error(
            ERR_DESERIALIZATION,
            format!("TX decode failed: {hex} Make sure the tx has at least one input."),
        )
    })
}

/// Core `TxToUniv` `include_hex`: `decoderawtransaction` omits the top-level
/// `hex`, the other verbose tx objects print it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TxHex {
    Print,
    Omit,
}

pub fn tx_to_json(
    tx: &Transaction,
    txid: Option<&[u8; 32]>,
    extra: Option<Value>,
    network: BtcNetwork,
    hex: TxHex,
) -> Value {
    let raw = rbitcoin_consensus::wire::encode_tx(tx);
    let weight = tx.base_size() * (bitcoin::constants::WITNESS_SCALE_FACTOR - 1) + raw.len();
    let txid_bytes = match txid {
        Some(id) => *id,
        None => tx.compute_txid().to_byte_array(),
    };
    let txid_hex = hash_hex_display(&txid_bytes);
    let mut vin = Vec::new();
    for inp in &tx.input {
        let mut row = if tx.is_coinbase() {
            json!({
                "coinbase": rbitcoin_primitives::hex_encode(inp.script_sig.as_bytes() ),
                "sequence": inp.sequence.to_consensus_u32(),
            })
        } else {
            json!({
                "txid": hash_hex_display(&inp.previous_output.txid.to_byte_array()),
                "vout": inp.previous_output.vout,
                "scriptSig": {
                    "asm": script_asm(&inp.script_sig, SighashAsm::Decode),
                    "hex": rbitcoin_primitives::hex_encode(inp.script_sig.as_bytes() ),
                },
                "sequence": inp.sequence.to_consensus_u32(),
            })
        };
        // Core keeps a segwit coinbase's witness reserved value here too.
        if !inp.witness.is_empty() {
            let stack: Vec<String> = inp
                .witness
                .iter()
                .map(rbitcoin_primitives::hex_encode)
                .collect();
            if let Some(m) = row.as_object_mut() {
                m.insert("txinwitness".into(), json!(stack));
            }
        }
        vin.push(row);
    }
    let mut vout = Vec::new();
    for (i, out) in tx.output.iter().enumerate() {
        // Core reads `nValue` as a signed `CAmount`: a decoded value above
        // `i64::MAX` prints negative there too.
        vout.push(json!({
            "value": sat_btc_json(out.value.to_sat() as i64),
            "n": i,
            "scriptPubKey": script_pubkey_json(&out.script_pubkey, network),
        }));
    }
    let mut obj = json!({
        "txid": txid_hex,
        "hash": hash_hex_display(bitcoin::hashes::sha256d::Hash::hash(&raw).as_byte_array()),
        "version": tx.version.0 as u32,
        "size": raw.len(),
        "vsize": rbitcoin_consensus::policy::vbytes_ceil(weight as u64),
        "weight": weight,
        "locktime": tx.lock_time.to_consensus_u32(),
        "vin": vin,
        "vout": vout,
    });
    if hex == TxHex::Print {
        obj["hex"] = json!(rbitcoin_primitives::hex_encode(&raw));
    }
    if let Some(Value::Object(m)) = extra {
        if let Some(o) = obj.as_object_mut() {
            for (k, v) in m {
                o.insert(k, v);
            }
        }
    }
    obj
}
