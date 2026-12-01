use reqwest::header::ACCEPT;
use reqwest::{Method, Response};
use savesync_core::api::{ServerEvent, routes};

use super::{ClientError, ServerClient, transport_error};

const MAX_EVENT: usize = 1 << 20;

#[derive(Debug)]
pub struct EventStream {
    response: Response,
    buffer: Vec<u8>,
}

impl ServerClient {
    pub async fn open_events(&self) -> Result<EventStream, ClientError> {
        let request = self
            .authed(Method::GET, routes::EVENTS)?
            .header(ACCEPT, "text/event-stream");
        let response = self.send(request).await?;
        Ok(EventStream {
            response,
            buffer: Vec::new(),
        })
    }
}

impl EventStream {
    pub async fn next(&mut self) -> Option<Result<ServerEvent, ClientError>> {
        loop {
            while let Some(block) = take_block(&mut self.buffer) {
                if let Some(data) = block {
                    return Some(Ok(decode(&data)));
                }
            }
            match self.response.chunk().await {
                Ok(Some(chunk)) => {
                    self.buffer.extend(chunk.iter().filter(|b| **b != b'\r'));
                    if self.buffer.len() > MAX_EVENT {
                        return Some(Err(ClientError::Protocol("événement trop long".into())));
                    }
                }
                Ok(None) => return None,
                Err(error) => return Some(Err(transport_error(&error))),
            }
        }
    }
}

/// Illisible (forme d'un serveur plus récent) : ignoré comme un type inconnu, le flux reste ouvert.
fn decode(data: &str) -> ServerEvent {
    serde_json::from_str(data).unwrap_or(ServerEvent::Unknown)
}

/// `Some(None)` : un bloc sans données (maintien, commentaire).
fn take_block(buffer: &mut Vec<u8>) -> Option<Option<String>> {
    let end = buffer.windows(2).position(|w| w == b"\n\n")?;
    let block = String::from_utf8_lossy(&buffer[..end]).into_owned();
    buffer.drain(..end + 2);
    let data: Vec<&str> = block
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|value| value.strip_prefix(' ').unwrap_or(value))
        .collect();
    Some((!data.is_empty()).then(|| data.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_and_comments() {
        let input = ": maintien\n\nevent: resync\ndata: {\"type\":\"resync\"}\r\n\r\ndata: a\ndata: b\n\ndata: incompl";
        let mut buffer: Vec<u8> = input.bytes().filter(|b| *b != b'\r').collect();
        let mut parsed = Vec::new();
        while let Some(block) = take_block(&mut buffer) {
            parsed.push(block);
        }
        assert_eq!(
            parsed,
            [None, Some("{\"type\":\"resync\"}".into()), Some("a\nb".into())]
        );
        assert_eq!(buffer, b"data: incompl");
        let event: ServerEvent = serde_json::from_str(parsed[1].as_deref().unwrap()).unwrap();
        assert_eq!(event, ServerEvent::Resync);
        let unknown: ServerEvent = serde_json::from_str("{\"type\":\"quota\"}").unwrap();
        assert_eq!(unknown, ServerEvent::Unknown);
        assert_eq!(
            decode(r#"{"type":"head_changed","game":"forme:inconnue"}"#),
            ServerEvent::Unknown
        );
        assert_eq!(decode("pas du json"), ServerEvent::Unknown);
        assert_eq!(decode(r#"{"type":"resync"}"#), ServerEvent::Resync);
    }
}
