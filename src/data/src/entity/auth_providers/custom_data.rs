use rauthy_common::utils::{deserialize, serialize};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};

const TYP_APPLE: u8 = 1;

/// The value of the `custom_data` column. It does not depend on the content, so it can always be
/// deserialized, and `typ` tells what `data` is.
#[derive(Debug, Serialize, Deserialize)]
struct ProviderCustomData {
    typ: u8,
    data: Vec<u8>,
}

/// Data that only a single type of provider needs. `data` has no field names or versions, so a
/// variant must never change. Add a new one with its own `typ` instead.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderCustomDataInner {
    Apple(AppleCustomData),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppleCustomData {
    pub team_id: String,
    pub key_id: String,
}

impl ProviderCustomDataInner {
    pub fn to_bytes(&self) -> Result<Vec<u8>, ErrorResponse> {
        let (typ, data) = match self {
            Self::Apple(data) => (TYP_APPLE, serialize(data)?),
        };
        serialize(&ProviderCustomData { typ, data })
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ErrorResponse> {
        let ProviderCustomData { typ, data } = deserialize(bytes)?;
        match typ {
            TYP_APPLE => Ok(Self::Apple(deserialize(&data)?)),
            _ => Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("Unknown type of provider custom data: {typ}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_provider_custom_data() -> Result<(), ErrorResponse> {
        let apple = ProviderCustomDataInner::Apple(AppleCustomData {
            team_id: "TEAM123456".to_string(),
            key_id: "KEY1234567".to_string(),
        });
        let bytes = apple.to_bytes()?;
        assert_eq!(ProviderCustomDataInner::from_bytes(&bytes)?, apple);

        // the stored format is fixed
        let mut expected = vec![1, 36, 0, 0, 0, 0, 0, 0, 0];
        expected.extend_from_slice(b"\x0a\0\0\0\0\0\0\0TEAM123456");
        expected.extend_from_slice(b"\x0a\0\0\0\0\0\0\0KEY1234567");
        assert_eq!(bytes, expected);

        // unknown types and broken data are errors
        let unknown = serialize(&ProviderCustomData {
            typ: 0,
            data: Vec::default(),
        })?;
        assert!(ProviderCustomDataInner::from_bytes(&unknown).is_err());
        assert!(ProviderCustomDataInner::from_bytes(&bytes[..20]).is_err());
        assert!(ProviderCustomDataInner::from_bytes(&[]).is_err());

        Ok(())
    }
}
