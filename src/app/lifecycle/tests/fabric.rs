use crate::storage::Store;

/// Persist a fresh fabric and return its operational instance name.
pub(super) fn store_test_fabric(store: &Store) -> String {
    use rs_matter::{
        cert::{MAX_CERT_TLV_AND_ASN1_LEN, r#gen::VALID_FOREVER},
        crypto::{
            CanonAeadKey, CanonPkcSecretKey, Crypto, Rng, SecretKey, SigningSecretKey,
            default_crypto,
        },
        dm::devices::test::DAC_PRIVKEY,
        fabric::Fabrics,
        onboard::{cac::RcacGenerator, noc::NocGenerator},
        persist::{FABRIC_KEYS_START, KV_BUF_SIZE},
        tlv::{TLVTag, ToTLV},
        utils::storage::WriteBuf,
    };

    let crypto = default_crypto(rand::rng(), DAC_PRIVKEY);
    let mut rcac_buffer = [0; MAX_CERT_TLV_AND_ASN1_LEN];
    let mut rcac_generator = RcacGenerator::new(&mut rcac_buffer);
    let (rcac_key, rcac) = rcac_generator.generate(&crypto, 1, VALID_FOREVER).unwrap();
    let key = crypto.generate_secret_key().unwrap();
    let mut private_key = CanonPkcSecretKey::new();
    key.write_canon(&mut private_key).unwrap();
    let mut csr_buffer = [0; 256];
    let csr = key.csr(&mut csr_buffer).unwrap();
    let mut noc_buffer = [0; MAX_CERT_TLV_AND_ASN1_LEN];
    let mut noc_generator =
        NocGenerator::create(rcac_key.reference(), rcac, &[], &mut noc_buffer).unwrap();
    let noc = noc_generator
        .generate(&crypto, csr, 2, &[], VALID_FOREVER)
        .unwrap();
    let mut ipk = CanonAeadKey::new();
    crypto.rand().unwrap().fill_bytes(ipk.access_mut());
    let mut fabrics = Fabrics::new();
    let fabric = fabrics
        .add(
            &crypto,
            private_key.reference(),
            rcac,
            noc,
            &[],
            Some(ipk.reference()),
            0xFFF1,
            3,
        )
        .unwrap();
    let mut buffer = [0; KV_BUF_SIZE];
    let mut writer = WriteBuf::new(&mut buffer);
    fabric.to_tlv(&TLVTag::Anonymous, &mut writer).unwrap();
    store
        .matter()
        .put(
            FABRIC_KEYS_START + u16::from(fabric.fab_idx().get()),
            writer.as_slice(),
        )
        .unwrap();
    format!(
        "{:016X}-{:016X}",
        fabric.compressed_fabric_id(),
        fabric.node_id()
    )
}
