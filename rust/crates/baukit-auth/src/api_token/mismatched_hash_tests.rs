use super::{tests::instant, *};

#[tokio::test]
async fn a_store_returning_a_mismatched_hash_does_not_authenticate() {
    struct WrongHashStore;

    impl ApiTokenStore for WrongHashStore {
        async fn create(&self, _record: ApiTokenRecord) -> Result<ApiToken, ApiTokenStoreError> {
            unreachable!("not used")
        }

        fn find_by_hash(
            &self,
            _secret_hash: &[u8],
        ) -> impl Future<Output = Result<Option<StoredApiToken>, ApiTokenStoreError>> + Send
        {
            std::future::ready(Ok(Some(StoredApiToken {
                token: ApiToken {
                    id: Uuid::now_v7(),
                    owner_id: Uuid::now_v7(),
                    name: "Mismatched".to_owned(),
                    display_prefix: "bk_012345".to_owned(),
                    grants: BTreeSet::new(),
                    ask_first: BTreeSet::new(),
                    write_limit_per_day: None,
                    spend_limit_per_day: None,
                    resources: ChosenObjects::default(),
                    created_at: instant(),
                    expires_at: None,
                    last_used_at: None,
                    revoked_at: None,
                },
                secret_hash: vec![0_u8; 32],
            })))
        }

        async fn touch_last_used(
            &self,
            _token_id: Uuid,
            _used_at: Timestamp,
        ) -> Result<(), ApiTokenStoreError> {
            unreachable!("not used")
        }

        async fn revoke(
            &self,
            _owner_id: Uuid,
            _token_id: Uuid,
            _revoked_at: Timestamp,
        ) -> Result<bool, ApiTokenStoreError> {
            unreachable!("not used")
        }

        async fn list_for_owner(
            &self,
            _owner_id: Uuid,
            _now: Timestamp,
        ) -> Result<Vec<ApiToken>, ApiTokenStoreError> {
            unreachable!("not used")
        }
    }

    let service = ApiTokenService::new(Arc::new(WrongHashStore));

    assert!(matches!(
        service
            .verify_at("bk_0123456789ABCDEFGHIJKLMNOPQRSTUV", instant())
            .await,
        Err(ApiTokenError::Invalid)
    ));
}
