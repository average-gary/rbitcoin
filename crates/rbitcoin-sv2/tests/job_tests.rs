use rbitcoin_sv2::job::{extranonce_len, wire_code};

#[test]
fn a_reject_code_is_cut_to_the_wire_limit_on_a_char_boundary() {
    assert_eq!(wire_code("bad-blk-weight"), "bad-blk-weight");
    let exact = "x".repeat(255);
    assert_eq!(wire_code(&exact), exact);
    let long = format!("{exact}tail");
    assert_eq!(wire_code(&long), exact);
    let wide = format!("{}é", "x".repeat(254));
    assert_eq!(wire_code(&wide), "x".repeat(254), "no split character");
}

fn prefix(segwit: bool, inputs: u8, len: u8, present: usize) -> Vec<u8> {
    let mut p = vec![2, 0, 0, 0];
    if segwit {
        p.extend([0, 1]);
    }
    p.push(inputs);
    p.extend([0; 32]);
    p.extend([0xff; 4]);
    p.push(len);
    p.resize(p.len() + present, 0x51);
    p
}

#[test]
fn extranonce_is_the_declared_script_sig_length_past_the_prefix() {
    assert_eq!(extranonce_len(&prefix(false, 1, 11, 3)), Some(8));
    assert_eq!(extranonce_len(&prefix(true, 1, 11, 3)), Some(8));
    assert_eq!(extranonce_len(&prefix(true, 1, 3, 3)), Some(0));
    assert_eq!(extranonce_len(&prefix(true, 1, 100, 0)), Some(100));
    assert_eq!(extranonce_len(&prefix(true, 2, 11, 3)), None, "two inputs");
    assert_eq!(
        extranonce_len(&prefix(true, 1, 2, 3)),
        None,
        "shorter than present"
    );
    assert_eq!(
        extranonce_len(&prefix(true, 1, 101, 0)),
        None,
        "over the coinbase max"
    );
    assert_eq!(
        extranonce_len(&prefix(true, 1, 1, 0)),
        None,
        "under the coinbase min"
    );
    assert_eq!(
        extranonce_len(&prefix(true, 1, 11, 3)[..40]),
        None,
        "truncated"
    );
    assert_eq!(extranonce_len(&[]), None);
}
