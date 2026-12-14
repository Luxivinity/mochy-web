use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct YouTubeClient {
    pub name: &'static str,
    pub version: &'static str,
    pub id: &'static str,
    pub user_agent: &'static str,
    pub os_name: Option<&'static str>,
    pub os_version: Option<&'static str>,
    pub device_make: Option<&'static str>,
    pub device_model: Option<&'static str>,
    pub api_origin: &'static str,
    pub api_format_version: &'static str,
    pub client_screen: Option<&'static str>,
    pub platform: Option<&'static str>,
    pub own_visitor_id: bool,
    pub send_origin_headers: bool,
}

impl YouTubeClient {
    pub const WEB_USER_AGENT: &'static str =
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0";

    pub const WEB_REMIX: YouTubeClient = YouTubeClient {
        name: "WEB_REMIX",
        version: "1.20260707.12.00",
        id: "67",
        user_agent: Self::WEB_USER_AGENT,
        os_name: None,
        os_version: None,
        device_make: None,
        device_model: None,
        api_origin: "https://music.youtube.com",
        api_format_version: "1",
        client_screen: None,
        platform: None,
        own_visitor_id: false,
        send_origin_headers: true,
    };

    pub const WEB: YouTubeClient = YouTubeClient {
        name: "WEB",
        version: "2.20260708.00.00",
        id: "1",
        user_agent: Self::WEB_USER_AGENT,
        os_name: None,
        os_version: None,
        device_make: None,
        device_model: None,
        api_origin: "https://music.youtube.com",
        api_format_version: "1",
        client_screen: None,
        platform: None,
        own_visitor_id: false,
        send_origin_headers: true,
    };

    pub const VISION_OS: YouTubeClient = YouTubeClient {
        name: "VISIONOS",
        version: "1.04",
        id: "101",
        user_agent: "com.google.visionos.youtube/1.04(RealityDevice17,1; U; CPU visionOS 26_6_0 like Mac OS X; US)",
        os_name: Some("visionOS"),
        os_version: Some("26.6.0.23O770"),
        device_make: Some("Apple"),
        device_model: Some("RealityDevice17,1"),
        api_origin: "https://www.youtube.com",
        api_format_version: "2",
        client_screen: Some("WATCH"),
        platform: Some("MOBILE"),
        own_visitor_id: true,
        send_origin_headers: false,
    };

    pub const IPAD_OS: YouTubeClient = YouTubeClient {
        name: "IOS",
        version: "21.03.3",
        id: "5",
        user_agent: "com.google.ios.youtube/21.03.3 (iPad7,6; U; CPU iPadOS 17_7_10 like Mac OS X; en-US)",
        os_name: Some("iPadOS"),
        os_version: Some("17.7.10.21H450"),
        device_make: Some("Apple"),
        device_model: Some("iPad7,6"),
        api_origin: "https://music.youtube.com",
        api_format_version: "1",
        client_screen: None,
        platform: None,
        own_visitor_id: false,
        send_origin_headers: false,
    };

    pub fn context(&self, visitor_data: Option<&str>) -> Value {
        let mut client = json!({
            "clientName": self.name,
            "clientVersion": self.version,
            "gl": "US",
            "hl": "en",
        });
        if let Some(map) = client.as_object_mut() {
            if let Some(cs) = self.client_screen {
                map.insert("clientScreen".to_string(), json!(cs));
                map.insert("utcOffsetMinutes".to_string(), json!(0));
            }
            if let Some(p) = self.platform {
                map.insert("platform".to_string(), json!(p));
            }
            if let Some(v) = self.os_name {
                map.insert("osName".to_string(), json!(v));
            }
            if let Some(v) = self.os_version {
                map.insert("osVersion".to_string(), json!(v));
            }
            if let Some(v) = self.device_make {
                map.insert("deviceMake".to_string(), json!(v));
            }
            if let Some(v) = self.device_model {
                map.insert("deviceModel".to_string(), json!(v));
            }
            if let Some(v) = visitor_data {
                map.insert("visitorData".to_string(), json!(v));
            }
        }
        json!({ "client": client })
    }

    pub fn stream_headers(&self) -> HashMap<String, String> {
        let mut h = HashMap::new();
        h.insert("User-Agent".to_string(), self.user_agent.to_string());
        if !self.send_origin_headers {
            return h;
        }
        let is_remix = self.name == "WEB_REMIX";
        h.insert(
            "Referer".to_string(),
            if is_remix {
                "https://music.youtube.com/".to_string()
            } else {
                "https://www.youtube.com/".to_string()
            },
        );
        h.insert(
            "Origin".to_string(),
            if is_remix {
                "https://music.youtube.com".to_string()
            } else {
                "https://www.youtube.com".to_string()
            },
        );
        h
    }
}

#[cfg(test)]
mod tests {
    use super::YouTubeClient;

    #[test]
    fn vision_os_uses_native_youtube_origin_and_no_browser_headers() {
        let ctx = YouTubeClient::VISION_OS.context(Some("CgtTest"));
        let client = &ctx["client"];
        assert_eq!(client["clientName"], "VISIONOS");
        assert_eq!(client["clientVersion"], "1.04");
        assert_eq!(client["clientScreen"], "WATCH");
        assert_eq!(client["platform"], "MOBILE");
        assert_eq!(client["utcOffsetMinutes"], 0);
        assert_eq!(client["visitorData"], "CgtTest");
        assert_eq!(YouTubeClient::VISION_OS.api_origin, "https://www.youtube.com");
        assert_eq!(YouTubeClient::VISION_OS.api_format_version, "2");
        assert!(YouTubeClient::VISION_OS.own_visitor_id);

        let headers = YouTubeClient::VISION_OS.stream_headers();
        assert!(headers.contains_key("User-Agent"));
        assert!(!headers.contains_key("Origin"));
        assert!(!headers.contains_key("Referer"));
    }

    #[test]
    fn web_remix_keeps_music_origin_headers() {
        let headers = YouTubeClient::WEB_REMIX.stream_headers();
        assert_eq!(headers.get("Origin").map(String::as_str), Some("https://music.youtube.com"));
        assert_eq!(headers.get("Referer").map(String::as_str), Some("https://music.youtube.com/"));
    }
}
