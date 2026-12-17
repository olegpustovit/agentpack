use ap_abi::ERR_OK;
use ap_codemode::libap_codemode_abi;

#[test]
fn warm_advertised_operations_do_not_allocate() {
    let mut abi = ap_abi::info();
    assert_eq!(libap_codemode_abi(&mut abi), ERR_OK);
    assert_eq!(
        abi.caps, 0,
        "add warm ABI allocation fixtures for the new capabilities"
    );
}
