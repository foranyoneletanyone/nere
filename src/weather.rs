use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::{i18n::Language, ipc::percent_encode_query};

pub const DEFAULT_WEATHER_CITY: &str = "Istanbul";
const CACHE_TTL_SECS: u64 = 600;
const HTTP_CONNECT_TIMEOUT_MS: u64 = 2500;
const HTTP_READ_TIMEOUT_MS: u64 = 2500;
const HTTP_TOTAL_TIMEOUT_MS: u64 = 3500;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WeatherData {
    pub city: String,
    pub temperature_c: f64,
    pub apparent_c: f64,
    pub humidity: i64,
    pub weather_code: i64,
    pub is_day: bool,
    pub icon: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeatherError {
    pub offline: bool,
    pub message: String,
}

impl WeatherError {
    pub fn offline(lang: Language) -> Self {
        Self {
            offline: true,
            message: match lang {
                Language::En => "Offline".to_string(),
                Language::Tr => "Bağlantı yok".to_string(),
            },
        }
    }

    pub fn other(message: String) -> Self {
        Self {
            offline: false,
            message,
        }
    }
}

struct CachedWeather {
    data: WeatherData,
    fetched_at: Instant,
}

pub struct WeatherService {
    cache: HashMap<String, CachedWeather>,
}

impl WeatherService {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    pub fn get_cached(&self, city_input: &str, lang: Language) -> Option<WeatherData> {
        let key = effective_city(city_input).to_lowercase();
        let cached = self.cache.get(&key)?;
        if cached.fetched_at.elapsed() >= Duration::from_secs(CACHE_TTL_SECS) {
            return None;
        }
        let mut data = cached.data.clone();
        let (icon, desc) = describe_wmo_code(data.weather_code, data.is_day, lang);
        data.icon = icon.to_string();
        data.description = desc.to_string();
        Some(data)
    }

    pub fn put_cached(&mut self, city_input: &str, data: WeatherData) {
        let key = effective_city(city_input).to_lowercase();
        self.cache.insert(
            key,
            CachedWeather {
                data,
                fetched_at: Instant::now(),
            },
        );
    }
}

/// Fetches weather using the shared cache without ever holding the mutex across network I/O.
pub fn fetch_weather_shared(
    service: &Arc<Mutex<WeatherService>>,
    city_input: &str,
    lang: Language,
) -> Result<WeatherData, WeatherError> {
    if let Ok(guard) = service.lock() {
        if let Some(cached) = guard.get_cached(city_input, lang) {
            return Ok(cached);
        }
    }

    let city = effective_city(city_input);
    let agent = build_http_agent();
    let (resolved_name, lat, lon) = resolve_city_coords(&agent, city, lang)?;
    let data = fetch_open_meteo_forecast(&agent, &resolved_name, lat, lon, lang)?;

    if let Ok(mut guard) = service.lock() {
        guard.put_cached(city, data.clone());
    }
    Ok(data)
}

fn effective_city(city_input: &str) -> &str {
    let trimmed = city_input.trim();
    if trimmed.is_empty() {
        DEFAULT_WEATHER_CITY
    } else {
        trimmed
    }
}

fn build_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(HTTP_CONNECT_TIMEOUT_MS))
        .timeout_read(Duration::from_millis(HTTP_READ_TIMEOUT_MS))
        .timeout_write(Duration::from_millis(HTTP_READ_TIMEOUT_MS))
        .timeout(Duration::from_millis(HTTP_TOTAL_TIMEOUT_MS))
        .build()
}

fn resolve_city_coords(
    agent: &ureq::Agent,
    city: &str,
    lang: Language,
) -> Result<(String, f64, f64), WeatherError> {
    let lower = city.to_lowercase();
    if lower == "istanbul" || lower == "i̇stanbul" || lower == "İstanbul".to_lowercase() {
        let name = match lang {
            Language::En => "Istanbul",
            Language::Tr => "İstanbul",
        };
        return Ok((name.to_string(), 41.0082, 28.9784));
    }

    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language={}&format=json",
        percent_encode_query(city),
        lang.code()
    );

    let response = match agent.get(&url).call() {
        Ok(resp) => resp,
        Err(ureq::Error::Transport(_)) => return Err(WeatherError::offline(lang)),
        Err(ureq::Error::Status(_, _)) => {
            return Err(WeatherError::other(match lang {
                Language::En => format!("City lookup failed: {city}"),
                Language::Tr => format!("Şehir sorgusu başarısız: {city}"),
            }));
        }
    };

    let body = response
        .into_string()
        .map_err(|_| WeatherError::offline(lang))?;

    if let Some(coords) = parse_geocoding_json(&body) {
        return Ok(coords);
    }

    Err(WeatherError::other(match lang {
        Language::En => format!("City not found: {city}"),
        Language::Tr => format!("Şehir bulunamadı: {city}"),
    }))
}

fn fetch_open_meteo_forecast(
    agent: &ureq::Agent,
    city_name: &str,
    lat: f64,
    lon: f64,
    lang: Language,
) -> Result<WeatherData, WeatherError> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,relative_humidity_2m,apparent_temperature,weather_code,is_day&timezone=auto"
    );

    let response = match agent.get(&url).call() {
        Ok(resp) => resp,
        Err(ureq::Error::Transport(_)) => return Err(WeatherError::offline(lang)),
        Err(ureq::Error::Status(_, _)) => {
            return Err(WeatherError::other(match lang {
                Language::En => "Weather service unavailable.".to_string(),
                Language::Tr => "Hava durumu servisi yanıt vermedi.".to_string(),
            }));
        }
    };

    let body = response
        .into_string()
        .map_err(|_| WeatherError::offline(lang))?;

    parse_forecast_json(city_name, &body, lang).ok_or_else(|| {
        WeatherError::other(match lang {
            Language::En => "Failed to parse weather data.".to_string(),
            Language::Tr => "Hava durumu verisi ayrıştırılamadı.".to_string(),
        })
    })
}

pub fn parse_geocoding_json(raw: &str) -> Option<(String, f64, f64)> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let first = value.get("results")?.as_array()?.first()?;
    let name = first.get("name")?.as_str()?.trim().to_string();
    let lat = first.get("latitude")?.as_f64()?;
    let lon = first.get("longitude")?.as_f64()?;
    Some((name, lat, lon))
}

pub fn parse_forecast_json(city_name: &str, raw: &str, lang: Language) -> Option<WeatherData> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    let current = value.get("current")?;
    let temperature_c = current.get("temperature_2m")?.as_f64()?;
    let apparent_c = current
        .get("apparent_temperature")
        .and_then(|v| v.as_f64())
        .unwrap_or(temperature_c);
    let humidity = current
        .get("relative_humidity_2m")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let weather_code = current
        .get("weather_code")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let is_day = current
        .get("is_day")
        .and_then(|v| v.as_i64())
        .unwrap_or(1)
        != 0;

    let (icon, description) = describe_wmo_code(weather_code, is_day, lang);

    Some(WeatherData {
        city: city_name.to_string(),
        temperature_c,
        apparent_c,
        humidity,
        weather_code,
        is_day,
        icon: icon.to_string(),
        description: description.to_string(),
    })
}

pub fn describe_wmo_code(code: i64, is_day: bool, lang: Language) -> (&'static str, &'static str) {
    match (code, lang) {
        (0, Language::En) => (
            if is_day {
                "\u{2600}\u{FE0F}"
            } else {
                "\u{1F319}"
            },
            "Clear",
        ),
        (0, Language::Tr) => (
            if is_day {
                "\u{2600}\u{FE0F}"
            } else {
                "\u{1F319}"
            },
            "Açık",
        ),
        (1, Language::En) => (
            if is_day {
                "\u{1F324}\u{FE0F}"
            } else {
                "\u{2601}\u{FE0F}"
            },
            "Mostly Clear",
        ),
        (1, Language::Tr) => (
            if is_day {
                "\u{1F324}\u{FE0F}"
            } else {
                "\u{2601}\u{FE0F}"
            },
            "Az Bulutlu",
        ),
        (2, Language::En) => ("\u{26C5}", "Partly Cloudy"),
        (2, Language::Tr) => ("\u{26C5}", "Parçalı Bulutlu"),
        (3, Language::En) => ("\u{2601}\u{FE0F}", "Overcast"),
        (3, Language::Tr) => ("\u{2601}\u{FE0F}", "Kapalı"),
        (45 | 48, Language::En) => ("\u{1F32B}\u{FE0F}", "Foggy"),
        (45 | 48, Language::Tr) => ("\u{1F32B}\u{FE0F}", "Sisli"),
        (51 | 53 | 55 | 56 | 57, Language::En) => ("\u{1F326}\u{FE0F}", "Drizzle"),
        (51 | 53 | 55 | 56 | 57, Language::Tr) => ("\u{1F326}\u{FE0F}", "Çiseleyen Yağmur"),
        (61 | 63 | 65 | 66 | 67 | 80 | 81 | 82, Language::En) => ("\u{1F327}\u{FE0F}", "Rainy"),
        (61 | 63 | 65 | 66 | 67 | 80 | 81 | 82, Language::Tr) => ("\u{1F327}\u{FE0F}", "Yağmurlu"),
        (71 | 73 | 75 | 77 | 85 | 86, Language::En) => ("\u{2744}\u{FE0F}", "Snowy"),
        (71 | 73 | 75 | 77 | 85 | 86, Language::Tr) => ("\u{2744}\u{FE0F}", "Karlı"),
        (95 | 96 | 99, Language::En) => ("\u{26C8}\u{FE0F}", "Thunderstorm"),
        (95 | 96 | 99, Language::Tr) => ("\u{26C8}\u{FE0F}", "Fırtına"),
        (_, Language::En) => ("\u{26C5}", "Variable"),
        (_, Language::Tr) => ("\u{26C5}", "Değişken"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_meteo_geocoding_and_forecast_payloads() {
        let geo = r#"{"results":[{"name":"Istanbul","latitude":41.01384,"longitude":28.94966}]}"#;
        let (name, lat, lon) = parse_geocoding_json(geo).unwrap();
        assert_eq!(name, "Istanbul");
        assert!((lat - 41.01384).abs() < 1e-4);
        assert!((lon - 28.94966).abs() < 1e-4);

        let forecast = r#"{
            "current": {
                "temperature_2m": 16.4,
                "relative_humidity_2m": 64,
                "apparent_temperature": 15.1,
                "weather_code": 2,
                "is_day": 1
            }
        }"#;
        let data = parse_forecast_json("Istanbul", forecast, Language::En).unwrap();
        assert_eq!(data.city, "Istanbul");
        assert_eq!(data.humidity, 64);
        assert_eq!(data.description, "Partly Cloudy");
        assert!((data.temperature_c - 16.4).abs() < 1e-6);
        assert!((data.apparent_c - 15.1).abs() < 1e-6);
    }

    #[test]
    fn maps_day_and_night_wmo_codes() {
        assert_eq!(describe_wmo_code(0, true, Language::En).1, "Clear");
        assert_eq!(describe_wmo_code(0, false, Language::Tr).0, "\u{1F319}");
        assert_eq!(describe_wmo_code(63, true, Language::Tr).1, "Yağmurlu");
        assert_eq!(describe_wmo_code(73, true, Language::En).1, "Snowy");
        assert_eq!(describe_wmo_code(95, true, Language::En).1, "Thunderstorm");
    }

    #[test]
    fn returns_localized_offline_error() {
        let err_en = WeatherError::offline(Language::En);
        assert!(err_en.offline);
        assert_eq!(err_en.message, "Offline");

        let err_tr = WeatherError::offline(Language::Tr);
        assert!(err_tr.offline);
        assert_eq!(err_tr.message, "Bağlantı yok");
    }
}
