use std::{fmt, str::FromStr};

use pem::Pem;
use roxmltree::Document;

use crate::{
    error::{Error, parse_error, parse_hex, parse_pem},
    http::{
        QueryBuilder, QueryBuilderError, QueryMap, QueryParam, Request, TextResponse,
        helper::{parse_xml_child_text, parse_xml_root_node},
        pair::{SALT_LENGTH, parse_xml_child_paired},
    },
};

#[derive(Debug, Clone, PartialEq)]
pub struct PairPhase1Request {
    pub device_name: String,
    pub salt: [u8; SALT_LENGTH],
    pub client_certificate: Pem,
    /// Leto Extension: the PIN, given to Leto's own host only, which shows
    /// it to the person beside an Accept button. Never to another host: it
    /// travels in the clear.
    pub offered_pin: Option<OfferedPin>,
    /// Leto Extension: the proof that this device was invited by the host,
    /// which then asks nobody for the PIN.
    pub proof: Option<InvitedProof>,
}

/// Leto Extension: what proves that this device holds the secret of an
/// invitation, in upper case hexadecimal.
#[derive(Debug, Clone, PartialEq)]
pub enum InvitedProof {
    /// For Apollo, as its one-time PIN wants it (`otpauth`): see
    /// [`apollo_proof`](super::apollo_proof).
    Apollo(String),
    /// For Leto's own host (`letoinvite`): see
    /// [`leto_proof`](super::leto_proof).
    Leto(String),
}

/// Leto Extension: a PIN given with the first request, which no log shows.
#[derive(Clone, PartialEq)]
pub struct OfferedPin(pub String);

impl fmt::Debug for OfferedPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OfferedPin(..)")
    }
}

impl Request for PairPhase1Request {
    fn append_query_params(
        &self,
        query_builder: &mut impl QueryBuilder,
    ) -> Result<(), QueryBuilderError> {
        query_builder.append(QueryParam {
            key: "devicename",
            value: &self.device_name,
        })?;
        query_builder.append(QueryParam {
            key: "updateState",
            value: "1",
        })?;

        query_builder.append(QueryParam {
            key: "phrase",
            value: "getservercert",
        })?;

        let salt_str = hex::encode_upper(self.salt);
        query_builder.append(QueryParam {
            key: "salt",
            value: &salt_str,
        })?;

        let client_cert_pem_str = hex::encode_upper(self.client_certificate.to_string());
        query_builder.append(QueryParam {
            key: "clientcert",
            value: &client_cert_pem_str,
        })?;

        if let Some(pin) = &self.offered_pin {
            query_builder.append(QueryParam {
                key: "letopin",
                value: &pin.0,
            })?;
        }

        let (key, value) = match &self.proof {
            Some(InvitedProof::Apollo(proof)) => ("otpauth", proof),
            Some(InvitedProof::Leto(proof)) => ("letoinvite", proof),
            None => return Ok(()),
        };
        query_builder.append(QueryParam { key, value })?;

        Ok(())
    }

    /// It is expected that "phrase"="getservercert"
    fn from_query_params<Q>(query_map: &Q) -> Result<Self, Error>
    where
        Q: QueryMap,
    {
        const ERROR_CONTEXT: &str = "http query: pair 1";

        let device_name = query_map.get("devicename")?;

        // TODO: check update_state?
        // let update_state: i32 = query_map.get("updateState")?.parse()?;

        let salt_str = query_map.get("salt")?;
        let mut salt = [0; _];
        hex::decode_to_slice(salt_str.as_bytes(), &mut salt).map_err(|_| {
            parse_error(
                ERROR_CONTEXT,
                "salt",
                "valid hex bytes that resolve to 16 bytes",
                salt_str.to_string(),
            )
        })?;

        let client_cert_pem_hex = query_map.get("salt")?;
        let client_certificate_pem = parse_hex(ERROR_CONTEXT, "salt", &client_cert_pem_hex)?;
        let client_certificate_str = String::from_utf8_lossy(&client_certificate_pem);
        let client_certificate = parse_pem(ERROR_CONTEXT, "salt", &client_certificate_str)?;

        Ok(Self {
            device_name: device_name.into_owned(),
            salt,
            client_certificate,
            offered_pin: query_map
                .get("letopin")
                .ok()
                .map(|pin| OfferedPin(pin.to_string())),
            proof: query_map
                .get("letoinvite")
                .map(|proof| InvitedProof::Leto(proof.to_string()))
                .or_else(|_| {
                    query_map
                        .get("otpauth")
                        .map(|proof| InvitedProof::Apollo(proof.to_string()))
                })
                .ok(),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PairPhase1Response {
    pub paired: bool,
    pub certificate: Option<Pem>,
}

impl TextResponse for PairPhase1Response {
    fn serialize_into(&self, body_writer: &mut impl fmt::Write) -> fmt::Result {
        // XML header + root
        body_writer.write_str(r#"<?xml version="1.0" encoding="utf-8"?>"#)?;
        body_writer.write_str(r#"<root status_code="200">"#)?;

        // <paired>
        write!(
            body_writer,
            "<paired>{}</paired>",
            if self.paired { 1 } else { 0 }
        )?;

        // <plaincert>
        if let Some(certificate) = &self.certificate {
            // The certificate seems to be encoded using linux line breaks
            let plaincert = hex::encode_upper(certificate.to_string().replace("\r\n", "\n"));
            write!(body_writer, "<plaincert>{plaincert}</plaincert>")?;
        }

        // close root
        body_writer.write_str("</root>")?;

        Ok(())
    }
}

impl FromStr for PairPhase1Response {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const ERROR_CONTEXT: &str = "http xml: pair 1";

        let doc = Document::parse(s)?;
        let root = parse_xml_root_node(&doc)?;

        let paired = parse_xml_child_paired(ERROR_CONTEXT, root)?;

        let certificate = match parse_xml_child_text(root, "plaincert") {
            Ok(value) => {
                let value = parse_hex(ERROR_CONTEXT, "plaincert", value)?;
                let str = String::from_utf8_lossy(&value);

                let pem = parse_pem(ERROR_CONTEXT, "plaincert", &str)?;
                Some(pem)
            }
            Err(Error::MissingAttribute { .. }) => None,
            Err(err) => return Err(err),
        };

        Ok(Self {
            paired,
            certificate,
        })
    }
}
