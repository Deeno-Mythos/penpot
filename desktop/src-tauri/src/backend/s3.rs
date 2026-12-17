//! Minimal S3-compatible (Backblaze B2) storage client using AWS Signature V4.
//!
//! Used when `S3_BUCKET` (+ credentials) are set. Keeps the local filesystem
//! as a cache so `/assets/*` serving keeps working.

use anyhow::{anyhow, Result};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug)]
pub struct S3Config {
    pub endpoint: String,  // e.g. https://s3.us-west-004.backblazeb2.com
    pub bucket: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
    pub force_path_style: bool,
}

#[derive(Clone)]
pub struct S3Client {
    pub cfg: S3Config,
    http: reqwest::Client,
}

impl S3Client {
    pub fn from_env() -> Option<Self> {
        let bucket = std::env::var("S3_BUCKET").ok().filter(|s| !s.is_empty())?;
        let access_key = std::env::var("S3_ACCESS_KEY").ok().filter(|s| !s.is_empty())?;
        let secret_key = std::env::var("S3_SECRET_KEY").ok().filter(|s| !s.is_empty())?;
        let endpoint = std::env::var("S3_ENDPOINT")
            .unwrap_or_else(|_| "https://s3.us-west-004.backblazeb2.com".to_string());
        let region = std::env::var("S3_REGION").unwrap_or_else(|_| "us-west-004".to_string());
        let force_path_style = std::env::var("S3_FORCE_PATH_STYLE")
            .map(|v| v != "false" && v != "0")
            .unwrap_or(true);
        Some(Self {
            cfg: S3Config { endpoint, bucket, region, access_key, secret_key, force_path_style },
            http: reqwest::Client::new(),
        })
    }

    fn host(&self) -> String {
        // endpoint like https://s3.us-west-004.backblazeb2.com
        self.cfg.endpoint.trim_end_matches('/').to_string()
    }

    fn object_url(&self, key: &str) -> String {
        let base = self.host();
        if self.cfg.force_path_style {
            format!("{}/{}", base, self.cfg.bucket) + "/" + key
        } else {
            // virtual-hosted style: bucket.host
            let host = base.replace("://", &format!("://{}.", self.cfg.bucket));
            format!("{}/{}", host, key)
        }
    }

    pub async fn put(&self, key: &str, content_type: &str, bytes: &[u8]) -> Result<()> {
        let url = self.object_url(key);
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();

        let payload_hash = sha256_hex(bytes);
        let host = url_host(&url);

        // Canonical request
        let canonical_uri = url_path(&url);
        let canonical_query = "";
        let canonical_headers = format!(
            "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n",
            host, payload_hash, amz_date
        );
        let signed_headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request = format!(
            "PUT\n{}\n{}\n{}\n{}\n{}",
            canonical_uri, canonical_query, canonical_headers, signed_headers, payload_hash
        );

        let credential_scope = format!("{}/{}/s3/aws4_request", date_stamp, self.cfg.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{}\n{}\n{}",
            amz_date,
            credential_scope,
            sha256_hex(canonical_request.as_bytes())
        );

        let signing_key = derive_signing_key(&self.cfg.secret_key, &date_stamp, &self.cfg.region, "s3");
        let signature = hex::encode(hmac_sha256(&signing_key, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
            self.cfg.access_key, credential_scope, signed_headers, signature
        );

        let resp = self
            .http
            .put(&url)
            .header("Host", host)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", payload_hash)
            .header("Content-Type", content_type)
            .header("Authorization", authorization)
            .body(bytes.to_vec())
            .send()
            .await
            .map_err(|e| anyhow!("s3 put request: {}", e))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("s3 put failed {}: {}", status, body));
        }
        Ok(())
    }

    pub async fn get(&self, key: &str) -> Result<Vec<u8>> {
        let url = self.object_url(key);
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();

        let payload_hash = sha256_hex(b"");
        let host = url_host(&url);
        let canonical_uri = url_path(&url);
        let canonical_query = "";
        let canonical_headers = format!(
            "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n",
            host, payload_hash, amz_date
        );
        let signed_headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request = format!(
            "GET\n{}\n{}\n{}\n{}\n{}",
            canonical_uri, canonical_query, canonical_headers, signed_headers, payload_hash
        );

        let credential_scope = format!("{}/{}/s3/aws4_request", date_stamp, self.cfg.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{}\n{}\n{}",
            amz_date,
            credential_scope,
            sha256_hex(canonical_request.as_bytes())
        );

        let signing_key = derive_signing_key(&self.cfg.secret_key, &date_stamp, &self.cfg.region, "s3");
        let signature = hex::encode(hmac_sha256(&signing_key, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
            self.cfg.access_key, credential_scope, signed_headers, signature
        );

        let resp = self
            .http
            .get(&url)
            .header("Host", host)
            .header("x-amz-date", amz_date)
            .header("x-amz-content-sha256", payload_hash)
            .header("Authorization", authorization)
            .send()
            .await
            .map_err(|e| anyhow!("s3 get request: {}", e))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("s3 get failed {}: {}", status, body));
        }
        let bytes = resp.bytes().await.map_err(|e| anyhow!("s3 get body: {}", e))?;
        Ok(bytes.to_vec())
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("hmac key");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn derive_signing_key(secret: &str, date_stamp: &str, region: &str, service: &str) -> Vec<u8> {
    let k_date = hmac_sha256(format!("AWS4{}", secret).as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    hmac_sha256(&k_service, b"aws4_request")
}

fn url_host(url: &str) -> String {
    // strip scheme
    let after = url.split("://").nth(1).unwrap_or(url);
    after.split('/').next().unwrap_or(after).to_string()
}

fn url_path(url: &str) -> String {
    let after = url.split("://").nth(1).unwrap_or(url);
    let rest = after.splitn(2, '/').nth(1).unwrap_or("");
    let path = format!("/{}", rest);
    // percent-encode? keys are uuids, fine. Ensure leading slash.
    if path == "/" { "/".to_string() } else { path }
}

// helper to keep PathBuf import used
#[allow(dead_code)]
pub fn _pb(_: PathBuf) {}
