// Independent B-D acceptance tests; synthetic local fixtures only.
// BD04/B01/AC07. No CredentialStore instance, OS API, network or real key.
use qwen_audio::{ApiHost, ApiKey, Connection, ErrorCode, Region};
const KEY_A: &str = "synthetic-bd-key-a-never-real";
const KEY_B: &str = "synthetic-bd-key-b-never-real";
fn connection(url: &str, key: &str) -> Connection {
    Connection::new(
        ApiHost::parse(url).unwrap(),
        ApiKey::new(key.to_owned()).unwrap(),
    )
}
#[test]
fn bd04_canonical_host_and_opaque_key_define_symmetric_equality() {
    for region in Region::ALL {
        let base = format!("https://fixture.{}.maas.aliyuncs.com", region.id());
        let a = connection(&base, KEY_A);
        for url in [
            base.clone(),
            format!("{base}/compatible-mode/v1"),
            format!("{base}/compatible-mode/v1/"),
        ] {
            let same = connection(&url, KEY_A);
            assert!(a.same_credentials(&same));
            assert!(same.same_credentials(&a));
        }
        assert!(a.same_credentials(&a));
        assert!(a.same_credentials(&a.clone()));
        let changed_key = connection(&base, KEY_B);
        let changed_workspace = connection(
            &format!("https://other.{}.maas.aliyuncs.com", region.id()),
            KEY_A,
        );
        for other in [changed_key, changed_workspace] {
            assert!(!a.same_credentials(&other));
            assert!(!other.same_credentials(&a));
        }
        let same_host = ApiHost::parse(&format!("{base}/compatible-mode/v1/")).unwrap();
        assert!(a.same_credentials(&a.with_host(same_host).unwrap()));
        let other_host =
            ApiHost::parse(&format!("https://other.{}.maas.aliyuncs.com", region.id())).unwrap();
        let error = a.with_host(other_host).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidKey);
        let diagnostic = format!("{a:?} {error:?} {error}");
        assert!(!diagnostic.contains(KEY_A));
        assert!(!diagnostic.contains(KEY_B));
    }
}
#[test]
fn bd04_identical_key_across_regions_is_not_the_same_connection() {
    for a in Region::ALL {
        for b in Region::ALL {
            let left = connection(
                &format!("https://fixture.{}.maas.aliyuncs.com", a.id()),
                KEY_A,
            );
            let right = connection(
                &format!("https://fixture.{}.maas.aliyuncs.com", b.id()),
                KEY_A,
            );
            assert_eq!(left.same_credentials(&right), a == b);
        }
    }
}
#[test]
fn bd04_invalid_destinations_remain_rejected_without_credentials() {
    for invalid in [
        "http://fixture.ap-northeast-1.maas.aliyuncs.com",
        "https://maas.aliyuncs.com",
        "https://fixture.example.invalid",
        "https://fixture.ap-northeast-1.maas.aliyuncs.com?override=1",
        "https://fixture.ap-northeast-1.maas.aliyuncs.com/other",
    ] {
        assert!(ApiHost::parse(invalid).is_err());
    }
}
