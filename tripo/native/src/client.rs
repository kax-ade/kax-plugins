//! Fixed-origin Studio API. No browser impersonation, redirects, or paid-call retries.
use super::{fail, Result};
use cadre_archive::{HttpRequest, HttpTransport};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};

pub(super) const MODEL: &str = "v3.1-20260211";
pub(super) const MAX_MODEL: usize = 32 * 1024 * 1024;
pub(super) const JSON_MAX: usize = 4 * 1024 * 1024;
pub(super) const PICTURE_MAX: usize = 20 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Client {
    pub http: Arc<dyn HttpTransport>,
    pub auth: String,
    pub api: String,
}
impl Client {
    pub fn new(http: Arc<dyn HttpTransport>) -> Self {
        Self {
            http,
            auth: "https://auth.tripo3d.ai".into(),
            api: "https://api.tripo3d.ai/v2/studio".into(),
        }
    }
    async fn request(
        &self,
        origin: &str,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        mut headers: Vec<(String, String)>,
    ) -> Result<Value> {
        headers.extend([
            ("user-agent".into(), "Cadre/Tripo-membership".into()),
            ("content-type".into(), "application/json".into()),
        ]);
        let request = HttpRequest {
            method,
            url: format!("{origin}{path}"),
            headers,
            body: body.map(|v| serde_json::to_vec(&v).unwrap()),
        };
        let response = tokio::time::timeout(
            Duration::from_secs(60),
            self.http.send_bounded(request, JSON_MAX),
        )
        .await
        .map_err(|_| {
            fail(
                "TRIPO_NETWORK",
                "Tripo did not answer. Read the retained job before starting other work.",
            )
        })?
        .map_err(|_| {
            fail(
                "TRIPO_NETWORK",
                "Tripo did not answer. Read the retained job before starting other work.",
            )
        })?;
        match response.status {
            401 => {
                return Err(fail(
                    "TRIPO_EXPIRED",
                    "Reconnect the original Tripo account.",
                ))
            }
            429 => {
                return Err(fail(
                    "TRIPO_RATE_LIMIT",
                    "Tripo refused this request because of its rate limit.",
                ))
            }
            410 => {
                return Err(fail(
                    "TRIPO_CODE_EXPIRED",
                    "This email code expired. Request another code.",
                ))
            }
            400 => {
                return Err(fail(
                    "TRIPO_REFUSED",
                    "Tripo refused the email, code, or request. Check it before trying again.",
                ))
            }
            500..=599 => {
                return Err(fail(
                    "TRIPO_NETWORK",
                    "Tripo is unavailable. A sent generation may still have been charged.",
                ))
            }
            200..=299 => (),
            _ => {
                return Err(fail(
                    "TRIPO_RESPONSE",
                    "Tripo returned an unexpected response. Sent work is retained without replay.",
                ))
            }
        }
        serde_json::from_slice(&response.body).map_err(|_| {
            fail(
                "TRIPO_RESPONSE",
                "Tripo returned unreadable data. Sent work is retained without replay.",
            )
        })
    }
    pub async fn auth(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        session: Option<&str>,
    ) -> Result<Value> {
        let headers = session
            .map(|s| vec![("x-session-token".into(), s.into())])
            .unwrap_or_default();
        self.request(&self.auth, method, path, body, headers).await
    }
    pub async fn api(
        &self,
        jwt: &str,
        method: &'static str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let answer = self
            .request(
                &self.api,
                method,
                path,
                body,
                vec![
                    ("authorization".into(), format!("Bearer {jwt}")),
                    ("origin".into(), "https://studio.tripo3d.ai".into()),
                ],
            )
            .await?;
        let code = answer["code"].as_i64().ok_or_else(|| {
            fail(
                "TRIPO_RESPONSE",
                "Tripo returned an invalid response envelope.",
            )
        })?;
        if code == 0 {
            return Ok(answer["data"].clone());
        }
        let (code, message) = match code {
            1002 => ("TRIPO_EXPIRED", "Reconnect the original Tripo account."),
            1007 => ("TRIPO_RATE_LIMIT", "Tripo refused this request because of its rate limit."),
            6102 => ("TRIPO_MEMBERSHIP", "This export requires a paid Tripo membership; the original model can be retrieved."),
            2010 | 5003 => ("TRIPO_CREDITS", "This account has insufficient Tripo credits."),
            2003 | 6105 | 12003 => ("TRIPO_LIMIT", "Tripo has another task running. Wait for it to finish."),
            1004 | 1013 | 1014 | 2001 | 2004 | 2034 | 2039 | 3000 | 6104 => ("TRIPO_REFUSED", "Tripo refused this request. Check the account and task in Tripo Studio."),
            // Unknown codes do not establish that a paid submit was refused before acceptance.
            _ => ("TRIPO_RESPONSE", "Tripo returned an unknown result. Sent work is retained without replay."),
        };
        Err(fail(code, message))
    }
    pub async fn newest(&self, jwt: &str) -> Result<Vec<Value>> {
        let value = self
            .api(
                jwt,
                "GET",
                "/assets/v2?size=20&offset=0&asset_type=mine",
                None,
            )
            .await?;
        let projects = value["projects"]
            .as_array()
            .filter(|p| p.len() <= 20)
            .ok_or_else(|| {
                fail(
                    "TRIPO_RESPONSE",
                    "Tripo history was unreadable. No candidate was adopted.",
                )
            })?;
        Ok(projects.iter().filter_map(|p| {
            let operator = identifier(&p["operator"]["operator_id"])?;
            let project = identifier(&p["id"]).or_else(|| identifier(&p["project_id"]))?;
            let at = p["operator"]["created_at"].as_f64().filter(|v| v.is_finite() && *v > 0.)?;
            Some(json!({"operator":operator,"project":project,"at":if at < 1e12 { at * 1000. } else {at}}))
        }).collect())
    }

    /// Upload one owner-reviewed workspace picture using the temporary S3 contract exposed by
    /// Tripo Studio. The token and audit are provider responses; no arbitrary URL is accepted.
    pub async fn picture(&self, jwt: &str, bytes: Vec<u8>, format: &str) -> Result<Value> {
        if bytes.is_empty()
            || bytes.len() > PICTURE_MAX
            || !["png", "jpg", "webp"].contains(&format)
        {
            return Err(fail(
                "TRIPO_IMAGE",
                "The reviewed Tripo picture is invalid or too large.",
            ));
        }
        let token = self
            .api(
                jwt,
                "POST",
                "/storage/temporary_token",
                Some(json!({"format":format,"client":"aws"})),
            )
            .await?;
        let bucket = token["resource_bucket"]
            .as_str()
            .filter(|s| {
                (3..=63).contains(&s.len())
                    && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                    && s.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
                    && !s.contains("..")
                    && s.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'
                    })
            })
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo returned an invalid upload bucket."))?;
        let key = token["resource_uri"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 1024
                    && s.split('/')
                        .all(|part| !part.is_empty() && part != "." && part != "..")
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
            })
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo returned an invalid upload key."))?;
        let host = token["host"]
            .as_str()
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo returned no upload host."))?;
        let host = host
            .trim()
            .trim_start_matches("https://")
            .trim_end_matches('/');
        let parsed = url::Url::parse(&format!("https://{host}"))
            .map_err(|_| fail("TRIPO_RESPONSE", "Tripo returned an invalid upload host."))?;
        let hostname = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let host_parts: Vec<&str> = hostname.split('.').collect();
        let (region, bucket_prefixed) = s3_endpoint(&host_parts, bucket)
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo returned an untrusted upload host."))?;
        if parsed.port_or_known_default() != Some(443)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.path() != "/"
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(fail(
                "TRIPO_RESPONSE",
                "Tripo returned an untrusted upload host.",
            ));
        }
        let upload_hostname = if bucket.contains('.') || bucket_prefixed {
            hostname.clone()
        } else {
            format!("{bucket}.{hostname}")
        };
        let url = if bucket.contains('.') {
            format!("https://{upload_hostname}/{bucket}/{key}")
        } else {
            format!("https://{upload_hostname}/{key}")
        };
        let digest = hex(&Sha256::digest(&bytes));
        let amz = sigv4_timestamp(time::UtcDateTime::now());
        let day = &amz[..8];
        let scope = format!("{day}/{region}/s3/aws4_request");
        let access = token["sts_ak"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo returned no upload credentials."))?;
        let secret = token["sts_sk"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo returned no upload credentials."))?;
        let session = token["session_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| fail("TRIPO_RESPONSE", "Tripo returned no upload credentials."))?;
        let canonical_headers = format!("host:{upload_hostname}\nx-amz-content-sha256:{digest}\nx-amz-date:{amz}\nx-amz-security-token:{session}\n");
        let canonical_path = if bucket.contains('.') {
            format!("/{bucket}/{key}")
        } else {
            format!("/{key}")
        };
        let canonical = format!("PUT\n{canonical_path}\n\n{canonical_headers}host;x-amz-content-sha256;x-amz-date;x-amz-security-token\n{digest}");
        let signing = format!(
            "AWS4-HMAC-SHA256\n{amz}\n{scope}\n{}",
            hex(&Sha256::digest(canonical.as_bytes()))
        );
        let k0 = hmac(format!("AWS4{secret}").as_bytes(), day);
        let k1 = hmac(&k0, region);
        let k2 = hmac(&k1, "s3");
        let k = hmac(&k2, "aws4_request");
        let signature = hex(&hmac(&k, &signing));
        let authorization = format!("AWS4-HMAC-SHA256 Credential={access}/{scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-security-token, Signature={signature}");
        let response = self
            .http
            .send_bounded(
                HttpRequest {
                    method: "PUT",
                    url: url.clone(),
                    headers: vec![
                        ("x-amz-content-sha256".into(), digest.clone()),
                        ("x-amz-date".into(), amz),
                        ("x-amz-security-token".into(), session.into()),
                        ("authorization".into(), authorization),
                    ],
                    body: Some(bytes),
                },
                PICTURE_MAX,
            )
            .await
            .map_err(|_| fail("TRIPO_IMAGE", "Tripo rejected the reviewed picture upload."))?;
        if !response.ok() {
            return Err(fail(
                "TRIPO_IMAGE",
                "Tripo rejected the reviewed picture upload.",
            ));
        }
        let audit = self
            .api(
                jwt,
                "POST",
                "/audit/image",
                Some(json!({"image":{"bucket":bucket,"key":key}})),
            )
            .await?;
        let verdict = audit["result"]
            .as_str()
            .unwrap_or("pass")
            .chars()
            .take(20)
            .collect::<String>();
        Ok(json!({"bucket":bucket,"key":key,"image_audit_result":verdict,"image_source":"upload"}))
    }
}
fn sigv4_timestamp(at: time::UtcDateTime) -> String {
    at.format(time::macros::format_description!(
        "[year][month][day]T[hour][minute][second]Z"
    ))
    .expect("SigV4 uses only UTC date and time components")
}

fn s3_endpoint<'a>(parts: &[&'a str], bucket: &str) -> Option<(&'a str, bool)> {
    let bucket_prefixed = !bucket.contains('.') && parts.first() == Some(&bucket);
    let endpoint = if bucket_prefixed { &parts[1..] } else { parts };
    if bucket.contains('.') && endpoint.first() != Some(&"s3") {
        return None;
    }
    let region = match endpoint {
        ["s3", "amazonaws", "com"] | ["s3-accelerate", "amazonaws", "com"] => "us-east-1",
        ["s3", region, "amazonaws", "com"] if valid_region(region) => region,
        ["s3", "dualstack", region, "amazonaws", "com"] if valid_region(region) => region,
        [service, "amazonaws", "com"] if service.strip_prefix("s3-").is_some_and(valid_region) => {
            service.strip_prefix("s3-").unwrap()
        }
        [service, "dualstack", "amazonaws", "com"]
            if service.strip_prefix("s3-").is_some_and(valid_region) =>
        {
            service.strip_prefix("s3-").unwrap()
        }
        _ => return None,
    };
    Some((region, bucket_prefixed))
}
fn valid_region(region: &str) -> bool {
    matches!(
        region,
        "af-south-1"
            | "ap-east-1"
            | "ap-northeast-1"
            | "ap-northeast-2"
            | "ap-northeast-3"
            | "ap-south-1"
            | "ap-south-2"
            | "ap-southeast-1"
            | "ap-southeast-2"
            | "ap-southeast-3"
            | "ap-southeast-4"
            | "ap-southeast-5"
            | "ca-central-1"
            | "ca-west-1"
            | "eu-central-1"
            | "eu-central-2"
            | "eu-north-1"
            | "eu-south-1"
            | "eu-south-2"
            | "eu-west-1"
            | "eu-west-2"
            | "eu-west-3"
            | "il-central-1"
            | "me-central-1"
            | "me-south-1"
            | "mx-central-1"
            | "sa-east-1"
            | "us-east-1"
            | "us-east-2"
            | "us-gov-east-1"
            | "us-gov-west-1"
            | "us-iso-east-1"
            | "us-iso-west-1"
            | "us-isob-east-1"
            | "us-isob-south-1"
            | "us-isof-east-1"
            | "us-isof-south-1"
            | "us-west-1"
            | "us-west-2"
    )
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut key = key.to_vec();
    if key.len() > 64 {
        key = Sha256::digest(&key).to_vec();
    }
    key.resize(64, 0);
    let mut inner = vec![0x36; 64];
    let mut outer = vec![0x5c; 64];
    for i in 0..64 {
        inner[i] ^= key[i];
        outer[i] ^= key[i];
    }
    let mut input = inner;
    input.extend_from_slice(data.as_bytes());
    let digest = Sha256::digest(&input);
    let mut output = outer;
    output.extend_from_slice(&digest);
    Sha256::digest(&output).to_vec()
}
pub(super) fn identifier(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 256
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}
pub(super) fn escaped(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}
pub(super) fn definite(error: &crate::asset_studio::StudioError) -> bool {
    matches!(
        error.code.as_str(),
        "TRIPO_EXPIRED"
            | "TRIPO_RATE_LIMIT"
            | "TRIPO_REFUSED"
            | "TRIPO_LIMIT"
            | "TRIPO_CREDITS"
            | "TRIPO_MEMBERSHIP"
    )
}
pub(super) fn cdn(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.port_or_known_default() == Some(443)
            && u.host_str().is_some_and(|h| {
                ["tripo3d.ai", "tripo3d.com"]
                    .iter()
                    .any(|base| h == *base || h.ends_with(&format!(".{base}")))
            })
    })
}

#[async_trait::async_trait]
pub(super) trait Download: Send + Sync {
    async fn model(&self, url: &str) -> Result<Vec<u8>>;
}
#[async_trait::async_trait]
impl Download for crate::http::DaemonHttpTransport {
    async fn model(&self, url: &str) -> Result<Vec<u8>> {
        self.download_allowlisted(url, crate::http::DownloadLimits { max_bytes: MAX_MODEL, timeout: Duration::from_secs(300) }, cdn, 3).await
            .map_err(|_| fail("TRIPO_DOWNLOAD", "The Tripo model could not be downloaded safely. The original task is retained; retry retrieval without generating again."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadre_archive::{HttpRequest, HttpResponse};
    use std::sync::Mutex;

    struct UploadCloud(Mutex<Vec<HttpRequest>>);
    #[async_trait::async_trait]
    impl HttpTransport for UploadCloud {
        async fn send(
            &self,
            request: HttpRequest,
        ) -> std::result::Result<HttpResponse, cadre_archive::ArchiveError> {
            let is_put = request.method == "PUT";
            self.0.lock().unwrap().push(request);
            let body = if is_put {
                vec![]
            } else if self.0.lock().unwrap().len() == 1 {
                serde_json::to_vec(&json!({"code":0,"data":{"resource_bucket":"bucket-name","resource_uri":"pictures/file.png","host":"s3.us-east-1.amazonaws.com","sts_ak":"AKIA_TEST","sts_sk":"secret","session_token":"session"}})).unwrap()
            } else {
                serde_json::to_vec(&json!({"code":0,"data":{"result":"pass"}})).unwrap()
            };
            Ok(HttpResponse { status: 200, body })
        }
    }

    #[test]
    fn sigv4_timestamp_preserves_the_signing_day_and_second() {
        let at = time::macros::utc_datetime!(2026-12-04 23:59:59.999999999);
        assert_eq!(sigv4_timestamp(at), "20261204T235959Z");
        assert_eq!(
            sigv4_timestamp(at + time::Duration::nanoseconds(1)),
            "20261205T000000Z"
        );
    }

    #[test]
    fn hmac_sha256_matches_rfc_vector() {
        assert_eq!(
            hex(&hmac(b"key", "The quick brown fox jumps over the lazy dog")),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    #[test]
    fn s3_host_rejects_untrusted_service_labels() {
        let attacker = "s3-attacker.amazonaws.com".split('.').collect::<Vec<_>>();
        assert!(s3_endpoint(&attacker, "bucket-name").is_none());
        let virtual_host = "bucket-name.s3.us-east-1.amazonaws.com"
            .split('.')
            .collect::<Vec<_>>();
        assert_eq!(
            s3_endpoint(&virtual_host, "bucket-name"),
            Some(("us-east-1", true))
        );
    }

    #[tokio::test]
    async fn picture_upload_signs_the_actual_virtual_host_and_audits_once() {
        let cloud = Arc::new(UploadCloud(Mutex::new(vec![])));
        let client = Client {
            http: cloud.clone(),
            auth: "https://auth.test".into(),
            api: "https://api.test".into(),
        };
        let result = client
            .picture("jwt", b"\x89PNG\r\n\x1a\n".to_vec(), "png")
            .await
            .unwrap();
        assert_eq!(result["image_source"], "upload");
        let requests = cloud.0.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].method, "PUT");
        assert!(!requests[1].headers.iter().any(|(name, _)| name == "host"));
        let date = requests[1]
            .headers
            .iter()
            .find_map(|(name, value)| (name == "x-amz-date").then_some(value))
            .expect("SigV4 date header");
        let scope = format!(
            "Credential=AKIA_TEST/{}/us-east-1/s3/aws4_request",
            &date[..8]
        );
        assert!(requests[1]
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value.contains(&scope)));
        assert!(requests[2].url.ends_with("/audit/image"));
    }
}
