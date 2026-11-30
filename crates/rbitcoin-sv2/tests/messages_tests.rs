use binary_sv2::{Seq064K, Str0255, B016M, B064K, U256};
use rbitcoin_sv2::messages::{
    ProposeTemplate, ProposeTemplateError, ProposeTemplateSuccess, ProvideMissingTransactions,
    ProvideMissingTransactionsSuccess,
};
use std::fmt::Debug;

/// Encode with the codec `NoiseWriter::send` frames and decode with the
/// one `Session::on_frame` uses.
fn round_trip<'a, T>(msg: T, bytes: &'a mut Vec<u8>)
where
    T: Clone
        + PartialEq
        + Debug
        + binary_sv2::Serialize
        + binary_sv2::GetSize
        + binary_sv2::Deserialize<'a>,
{
    *bytes = binary_sv2::to_bytes(msg.clone()).expect("encode");
    let back: T = binary_sv2::from_bytes(bytes).expect("decode");
    assert_eq!(back, msg);
}

#[test]
fn job_validation_messages_round_trip() {
    let (h1, h2, h3) = ([1u8; 32], [2u8; 32], [3u8; 32]);
    let (prefix, suffix, tx, details) = ([0xc0u8; 50], [0xc1u8; 100], [0xeeu8; 300], [1u8, 2, 3]);
    let mut bytes = Vec::new();
    round_trip(
        ProposeTemplate {
            request_id: 7,
            version: 0x2000_0000,
            coinbase_tx_prefix: B064K::try_from(&prefix[..]).unwrap(),
            coinbase_tx_suffix: B064K::try_from(&suffix[..]).unwrap(),
            wtxid_list: Seq064K::new(vec![U256::from(&h2), U256::from(&h3)]).unwrap(),
            excess_data: B064K::try_from(&details[..]).unwrap(),
        },
        &mut bytes,
    );
    let mut bytes = Vec::new();
    round_trip(
        ProvideMissingTransactions {
            request_id: 7,
            unknown_tx_position_list: Seq064K::new(vec![0u16, 5, u16::MAX]).unwrap(),
        },
        &mut bytes,
    );
    let mut bytes = Vec::new();
    round_trip(
        ProvideMissingTransactionsSuccess {
            request_id: 7,
            transaction_list: Seq064K::new(vec![B016M::try_from(&tx[..]).unwrap()]).unwrap(),
        },
        &mut bytes,
    );
    let mut bytes = Vec::new();
    round_trip(
        ProposeTemplateSuccess {
            request_id: 7,
            template_id: u64::MAX,
            prev_hash: U256::from(&h1),
            fees: 12_345,
        },
        &mut bytes,
    );
    let mut bytes = Vec::new();
    round_trip(
        ProposeTemplateError {
            request_id: 7,
            error_code: Str0255::try_from("bad-cb-decode").unwrap(),
            error_details: B064K::try_from(&details[..]).unwrap(),
        },
        &mut bytes,
    );
}
