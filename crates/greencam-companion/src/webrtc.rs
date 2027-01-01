//! Sans-I/O `str0m` WebRTC ICE/DTLS/SRTP + VP8 RTP receiver.
//!
//! Binds one UDP socket on the selected LAN IPv4 address, answers WHIP SDP offers
//! with VP8 only (no H.264, no `urn:3gpp:video-orientation` CVO extension), embeds
//! the concrete host candidate synchronously in the SDP answer (no Trickle ICE
//! `PATCH`), and delivers depacketized VP8 frames with monotonic `pts_ns`.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{KeyframeRequestKind, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{Extension, ExtensionMap};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

/// Maximum blocking duration of `UdpSocket::recv_from` so cancellation and
/// `Drop` complete promptly (well under the 200 ms teardown limit).
const MAX_SOCKET_POLL: Duration = Duration::from_millis(20);

/// Minimum spacing between recovery PLI requests to avoid flooding the phone on
/// burst packet loss.
const PLI_MIN_INTERVAL: Duration = Duration::from_millis(250);

/// Maximum UDP datagram buffer size matching `str0m`'s internal MTU ceiling.
const RECV_BUF_LEN: usize = 2000;

/// Video reordering buffer size in RTP packets.
///
/// `str0m`'s default (`30`) is smaller than a 1080p VP8 keyframe, which causes
/// incomplete-frame emissions and startup PLI keyframe storms. Raising this
/// adds no steady-state latency because contiguous frames emit immediately.
const REORDERING_SIZE_VIDEO: usize = 256;

/// Active WebRTC WHIP receiver session running on a dedicated background thread.
///
/// Dropping the session sets the shared cancellation flag, lets the short socket
/// read timeout wake the thread, and joins it before returning (<= 200 ms).
pub struct WebRtcSession {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for WebRtcSession {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Starts a VP8-only WebRTC WHIP receive session bound to `(bind_ip, 0)`.
///
/// Returns the synchronous SDP Answer (containing VP8, no H.264, no CVO extmap,
/// and the concrete `bind_ip:<udp_port>` host candidate) alongside the live
/// [`WebRtcSession`] guard.
pub fn start_whip_session(
    bind_ip: Ipv4Addr,
    offer_sdp: &str,
    cancel: Arc<AtomicBool>,
    need_pli: Arc<AtomicBool>,
    on_vp8_frame: impl FnMut(&[u8], u64) + Send + 'static,
) -> Result<(String, WebRtcSession), String> {
    if !sdp_has_vp8_video(offer_sdp, true) {
        return Err("SDP offer has no sendable VP8 video m-line".to_owned());
    }

    let offer =
        SdpOffer::from_sdp_string(offer_sdp).map_err(|e| format!("invalid SDP offer: {e}"))?;

    let socket = UdpSocket::bind(SocketAddr::from((bind_ip, 0)))
        .map_err(|e| format!("failed to bind WebRTC UDP socket on {bind_ip}: {e}"))?;
    let local_addr = socket
        .local_addr()
        .map_err(|e| format!("failed to read WebRTC UDP socket local address: {e}"))?;
    socket
        .set_read_timeout(Some(MAX_SOCKET_POLL))
        .map_err(|e| format!("failed to set WebRTC UDP read timeout: {e}"))?;

    let now = Instant::now();
    let mut rtc = RtcConfig::new()
        .clear_codecs()
        .enable_vp8(true)
        .set_ice_lite(true)
        .set_reordering_size_video(REORDERING_SIZE_VIDEO)
        .set_extension_map(extension_map_without_cvo())
        .build(now);

    let candidate = Candidate::host(local_addr, "udp")
        .map_err(|e| format!("failed to build local host candidate for {local_addr}: {e}"))?;
    rtc.add_local_candidate(candidate);

    let answer = rtc
        .sdp_api()
        .accept_offer(offer)
        .map_err(|e| format!("failed to accept WHIP SDP offer: {e}"))?;
    let answer_sdp = add_bitrate_hints(&answer.to_sdp_string());

    if !sdp_has_vp8_video(&answer_sdp, false) {
        return Err("negotiated SDP answer has no active VP8 video m-line".to_owned());
    }

    let thread_cancel = Arc::clone(&cancel);
    let thread = thread::Builder::new()
        .name("greencam-webrtc".to_owned())
        .spawn(move || {
            run_rtc_loop(
                rtc,
                socket,
                local_addr,
                thread_cancel,
                need_pli,
                on_vp8_frame,
            );
        })
        .map_err(|e| format!("failed to spawn WebRTC session thread: {e}"))?;

    Ok((
        answer_sdp,
        WebRtcSession {
            cancel,
            thread: Some(thread),
        },
    ))
}

/// Adds LAN-friendly bandwidth hints to the video m-line of the SDP answer so the
/// browser's VP8 encoder ramps to full 720p/1080p quality immediately.
fn add_bitrate_hints(sdp: &str) -> String {
    const FMTP: &str =
        "x-google-start-bitrate=2500;x-google-min-bitrate=1000;x-google-max-bitrate=4000";
    let vp8_pt = sdp.lines().find_map(|l| {
        let rest = l.strip_prefix("a=rtpmap:")?;
        let (pt, codec) = rest.split_once(' ')?;
        codec
            .to_ascii_uppercase()
            .starts_with("VP8/")
            .then(|| pt.to_owned())
    });
    let mut out = String::with_capacity(sdp.len() + 128);
    let mut in_video = false;
    let mut has_b = false;
    let mut fmtp_done = false;
    for line in sdp.split_inclusive('\n') {
        let t = line.trim_end();
        if t.starts_with("m=") {
            in_video = t.starts_with("m=video");
            has_b = false;
        }
        if in_video {
            if t.starts_with("b=AS:") {
                has_b = true;
            }
            if let Some(pt) = &vp8_pt {
                if let Some(rest) = t.strip_prefix(&format!("a=fmtp:{pt} ")) {
                    out.push_str(&format!("a=fmtp:{pt} {rest};{FMTP}\r\n"));
                    fmtp_done = true;
                    continue;
                }
            }
        }
        out.push_str(line);
        if in_video && !has_b && t.starts_with("c=") {
            out.push_str("b=AS:4500\r\n");
            has_b = true;
        }
        if in_video && !fmtp_done {
            if let Some(pt) = &vp8_pt {
                if t.starts_with(&format!("a=rtpmap:{pt} ")) {
                    if !line.ends_with('\n') {
                        out.push_str("\r\n");
                    }
                    out.push_str(&format!("a=fmtp:{pt} {FMTP}\r\n"));
                    fmtp_done = true;
                }
            }
        }
    }
    out
}

/// Standard `str0m` RTP extension map with `urn:3gpp:video-orientation` (CVO)
/// omitted so mobile browsers rotate portrait frames prior to VP8 encoding.
fn extension_map_without_cvo() -> ExtensionMap {
    let mut exts = ExtensionMap::empty();
    for (id, ext) in ExtensionMap::standard().iter() {
        if !matches!(ext, Extension::VideoOrientation) {
            exts.set(id, ext.clone());
        }
    }
    exts
}

/// Returns `true` when `sdp` contains an active `m=video` section (port != 0)
/// with at least one `VP8/90000` payload type listed in that m-line.
///
/// When `require_sending` is `true`, rejects m-lines marked `a=recvonly` or
/// `a=inactive` (omitted direction defaults to `sendrecv` per RFC 4566).
fn sdp_has_vp8_video(sdp: &str, require_sending: bool) -> bool {
    let mut in_video = false;
    let mut video_pts: Vec<&str> = Vec::new();
    let mut has_vp8_rtpmap = false;
    let mut can_send = true;

    let section_matches = |in_video: bool, has_vp8: bool, can_send: bool| -> bool {
        in_video && has_vp8 && (!require_sending || can_send)
    };

    for raw_line in sdp.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("m=") {
            if section_matches(in_video, has_vp8_rtpmap, can_send) {
                return true;
            }
            let mut parts = rest.split_whitespace();
            let media = parts.next();
            let port = parts
                .next()
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(0);
            let _proto = parts.next();
            in_video = media == Some("video") && port != 0;
            video_pts.clear();
            if in_video {
                video_pts.extend(parts);
            }
            has_vp8_rtpmap = false;
            can_send = true;
            continue;
        }

        if !in_video {
            continue;
        }

        if line == "a=recvonly" || line == "a=inactive" {
            can_send = false;
        } else if let Some(rtpmap) = line.strip_prefix("a=rtpmap:") {
            let mut parts = rtpmap.split_whitespace();
            if let (Some(pt), Some(encoding)) = (parts.next(), parts.next()) {
                if video_pts.contains(&pt) && encoding.eq_ignore_ascii_case("VP8/90000") {
                    has_vp8_rtpmap = true;
                }
            }
        }
    }

    section_matches(in_video, has_vp8_rtpmap, can_send)
}

/// Converts RTP `MediaTime` to monotonically increasing nanoseconds starting at 0.
struct PtsTracker {
    origin: Option<(u64, u32)>,
    last_ns: Option<u64>,
}

impl PtsTracker {
    fn new() -> Self {
        Self {
            origin: None,
            last_ns: None,
        }
    }

    fn next_pts_ns(&mut self, time: MediaTime) -> u64 {
        let numer = time.numer();
        let denom = time.denom();
        let raw_ns = match self.origin {
            None => {
                self.origin = Some((numer, denom));
                0
            }
            Some((base_numer, base_denom)) if denom == base_denom && denom > 0 => {
                let delta = numer.saturating_sub(base_numer);
                let ns = (u128::from(delta) * 1_000_000_000u128) / u128::from(denom);
                u64::try_from(ns).unwrap_or(u64::MAX)
            }
            Some((base_numer, base_denom)) if denom > 0 && base_denom > 0 => {
                let cur_ns = (u128::from(numer) * 1_000_000_000u128) / u128::from(denom);
                let base_ns = (u128::from(base_numer) * 1_000_000_000u128) / u128::from(base_denom);
                u64::try_from(cur_ns.saturating_sub(base_ns)).unwrap_or(u64::MAX)
            }
            Some(_) => 0,
        };

        let mono_ns = match self.last_ns {
            Some(prev) => raw_ns.max(prev.saturating_add(1)),
            None => raw_ns,
        };
        self.last_ns = Some(mono_ns);
        mono_ns
    }
}

fn run_rtc_loop(
    mut rtc: Rtc,
    socket: UdpSocket,
    local_addr: SocketAddr,
    cancel: Arc<AtomicBool>,
    need_pli: Arc<AtomicBool>,
    mut on_vp8_frame: impl FnMut(&[u8], u64) + Send + 'static,
) {
    let mut recv_buf = vec![0u8; RECV_BUF_LEN];
    let mut video_mid: Option<Mid> = None;
    let mut pli_pending = false;
    let mut last_pli_at: Option<Instant> = None;
    let mut pts = PtsTracker::new();
    let mut last_timeout = MAX_SOCKET_POLL;

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }

        if need_pli.swap(false, Ordering::AcqRel) {
            pli_pending = true;
        }

        // Drain poll_output completely before every subsequent mutation.
        let deadline = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(tx)) => {
                    let _ = socket.send_to(&tx.contents, tx.destination);
                }
                Ok(Output::Event(event)) => match event {
                    Event::MediaAdded(added) if added.kind == MediaKind::Video => {
                        video_mid = Some(added.mid);
                        pli_pending = true;
                    }
                    Event::Connected => {
                        if video_mid.is_some() {
                            pli_pending = true;
                        }
                    }
                    Event::MediaData(data) => {
                        let is_target_mid = video_mid.is_none_or(|mid| data.mid == mid);
                        if !is_target_mid || data.params.spec().codec != Codec::Vp8 {
                            continue;
                        }
                        if video_mid.is_none() {
                            video_mid = Some(data.mid);
                        }
                        if !data.contiguous {
                            pli_pending = true;
                        }
                        if !cancel.load(Ordering::Acquire) && !data.data.is_empty() {
                            let pts_ns = pts.next_pts_ns(data.time);
                            on_vp8_frame(&data.data, pts_ns);
                        }
                    }
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected)
                    | Event::Closed => {
                        return;
                    }
                    _ => {}
                },
                Err(_) => return,
            }
        };

        if cancel.load(Ordering::Acquire) {
            break;
        }

        // Request a PLI keyframe once connected / on recovery, then re-drain immediately.
        if pli_pending && rtc.is_connected() {
            let now = Instant::now();
            let cooldown_ok =
                last_pli_at.is_none_or(|prev| now.duration_since(prev) >= PLI_MIN_INTERVAL);
            if cooldown_ok {
                if let Some(mid) = video_mid {
                    if let Some(mut writer) = rtc.writer(mid) {
                        if !writer.is_request_keyframe_possible(KeyframeRequestKind::Pli) {
                            pli_pending = false;
                        } else if writer
                            .request_keyframe(None, KeyframeRequestKind::Pli)
                            .is_ok()
                        {
                            pli_pending = false;
                            last_pli_at = Some(now);
                            continue;
                        } else {
                            // Receiver SSRC not ready yet; wait until next packet/cooldown.
                            last_pli_at = Some(now);
                        }
                    }
                }
            }
        }

        let wait = deadline
            .saturating_duration_since(Instant::now())
            .clamp(Duration::from_millis(1), MAX_SOCKET_POLL);
        if wait != last_timeout {
            if socket.set_read_timeout(Some(wait)).is_err() {
                break;
            }
            last_timeout = wait;
        }

        match socket.recv_from(&mut recv_buf) {
            Ok((n, source)) => {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let Ok(receive) = Receive::new(Protocol::Udp, source, local_addr, &recv_buf[..n])
                else {
                    continue;
                };
                if rtc
                    .handle_input(Input::Receive(Instant::now(), receive))
                    .is_err()
                {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let now = Instant::now();
                if now >= deadline && rtc.handle_input(Input::Timeout(now)).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROWSER_OFFER_H264_VP8_CVO: &str = concat!(
        "v=0\r\n",
        "o=- 4611731400430051336 2 IN IP4 127.0.0.1\r\n",
        "s=-\r\n",
        "t=0 0\r\n",
        "a=group:BUNDLE 0\r\n",
        "a=extmap-allow-mixed\r\n",
        "a=msid-semantic: WMS stream0\r\n",
        "m=video 9 UDP/TLS/RTP/SAVPF 102 103 96 97\r\n",
        "c=IN IP4 0.0.0.0\r\n",
        "a=rtcp:9 IN IP4 0.0.0.0\r\n",
        "a=ice-ufrag:abcd\r\n",
        "a=ice-pwd:0123456789abcdef01234567\r\n",
        "a=ice-options:trickle\r\n",
        "a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:",
        "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF\r\n",
        "a=setup:actpass\r\n",
        "a=mid:0\r\n",
        "a=extmap:2 http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time\r\n",
        "a=extmap:3 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01\r\n",
        "a=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\n",
        "a=extmap:13 urn:3gpp:video-orientation\r\n",
        "a=sendonly\r\n",
        "a=rtcp-mux\r\n",
        "a=rtcp-rsize\r\n",
        "a=rtpmap:102 H264/90000\r\n",
        "a=rtcp-fb:102 nack\r\n",
        "a=rtcp-fb:102 nack pli\r\n",
        "a=rtcp-fb:102 ccm fir\r\n",
        "a=fmtp:102 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f\r\n",
        "a=rtpmap:103 rtx/90000\r\n",
        "a=fmtp:103 apt=102\r\n",
        "a=rtpmap:96 VP8/90000\r\n",
        "a=rtcp-fb:96 nack\r\n",
        "a=rtcp-fb:96 nack pli\r\n",
        "a=rtcp-fb:96 ccm fir\r\n",
        "a=rtpmap:97 rtx/90000\r\n",
        "a=fmtp:97 apt=96\r\n",
        "a=ssrc:123456 cname:phone-cam\r\n",
        "a=msid:stream0 video0\r\n",
    );

    const OFFER_H264_ONLY: &str = concat!(
        "v=0\r\n",
        "o=- 4611731400430051336 2 IN IP4 127.0.0.1\r\n",
        "s=-\r\n",
        "t=0 0\r\n",
        "a=group:BUNDLE 0\r\n",
        "m=video 9 UDP/TLS/RTP/SAVPF 102 103\r\n",
        "c=IN IP4 0.0.0.0\r\n",
        "a=ice-ufrag:abcd\r\n",
        "a=ice-pwd:0123456789abcdef01234567\r\n",
        "a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:",
        "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF\r\n",
        "a=setup:actpass\r\n",
        "a=mid:0\r\n",
        "a=sendonly\r\n",
        "a=rtcp-mux\r\n",
        "a=rtpmap:102 H264/90000\r\n",
        "a=fmtp:102 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f\r\n",
        "a=rtpmap:103 rtx/90000\r\n",
        "a=fmtp:103 apt=102\r\n",
    );

    #[test]
    fn whip_answer_selects_vp8_only_strips_cvo_and_includes_host_candidate() {
        let bind_ip = Ipv4Addr::LOCALHOST;
        let cancel = Arc::new(AtomicBool::new(false));
        let (answer, session) = start_whip_session(
            bind_ip,
            BROWSER_OFFER_H264_VP8_CVO,
            cancel,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .expect("valid browser offer with VP8 must succeed");

        let upper = answer.to_ascii_uppercase();
        assert!(
            upper.contains("VP8/90000"),
            "answer must include VP8:\n{answer}"
        );
        assert!(
            !upper.contains("H264"),
            "answer must NOT include H.264:\n{answer}"
        );
        assert!(
            !answer.contains("urn:3gpp:video-orientation"),
            "answer must NOT include CVO extmap:\n{answer}"
        );
        assert!(
            answer.lines().any(|line| {
                line.starts_with("a=candidate:")
                    && line.contains(" 127.0.0.1 ")
                    && line.contains(" typ host")
                    && line.to_ascii_lowercase().contains(" udp ")
            }),
            "answer must include concrete bind_ip UDP host candidate:\n{answer}"
        );

        assert!(answer.contains("b=AS:4500"), "missing b=AS:\n{answer}");
        assert!(
            answer.contains(
                "x-google-start-bitrate=2500;x-google-min-bitrate=1000;x-google-max-bitrate=4000"
            ),
            "missing VP8 bitrate fmtp:\n{answer}"
        );

        let start = Instant::now();
        drop(session);
        let elapsed = start.elapsed();
        assert!(
            elapsed <= Duration::from_millis(200),
            "WebRtcSession::drop took {elapsed:?}, expected <= 200ms"
        );
    }

    #[test]
    fn whip_rejects_offer_without_vp8() {
        let cancel = Arc::new(AtomicBool::new(false));
        let err = match start_whip_session(
            Ipv4Addr::LOCALHOST,
            OFFER_H264_ONLY,
            cancel,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        ) {
            Ok(_) => panic!("H.264-only offer must be rejected"),
            Err(err) => err,
        };
        assert!(
            err.to_ascii_lowercase().contains("vp8"),
            "error should mention VP8 requirement: {err}"
        );
    }

    #[test]
    fn whip_rejects_recvonly_or_port_zero_vp8_offer() {
        let recvonly = BROWSER_OFFER_H264_VP8_CVO.replace("a=sendonly", "a=recvonly");
        assert!(!sdp_has_vp8_video(&recvonly, true));

        let rejected = BROWSER_OFFER_H264_VP8_CVO.replace("m=video 9 ", "m=video 0 ");
        assert!(!sdp_has_vp8_video(&rejected, true));

        let cancel = Arc::new(AtomicBool::new(false));
        assert!(start_whip_session(
            Ipv4Addr::LOCALHOST,
            &recvonly,
            cancel,
            Arc::new(AtomicBool::new(false)),
            |_, _| {}
        )
        .is_err());
    }

    #[test]
    fn need_pli_flag_is_consumed_once() {
        let flag = Arc::new(AtomicBool::new(true));
        assert!(flag.swap(false, Ordering::AcqRel));
        assert!(!flag.swap(false, Ordering::AcqRel));
    }

    #[test]
    fn bitrate_hints_merge_into_existing_fmtp() {
        let sdp = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\nc=IN IP4 0.0.0.0\r\na=rtpmap:96 VP8/90000\r\na=fmtp:96 foo=1\r\n";
        let out = add_bitrate_hints(sdp);
        assert!(out.contains("a=fmtp:96 foo=1;x-google-start-bitrate=2500"));
        assert!(out.contains("c=IN IP4 0.0.0.0\r\nb=AS:4500\r\n"));
    }

    #[test]
    fn pts_tracker_is_strictly_monotonic() {
        let mut tracker = PtsTracker::new();
        assert_eq!(tracker.next_pts_ns(MediaTime::from_90khz(90_000)), 0);
        // 3000 / 90000 s = 33_333_333 ns
        assert_eq!(
            tracker.next_pts_ns(MediaTime::from_90khz(93_000)),
            33_333_333
        );
        // Duplicate timestamp advances by 1 ns
        assert_eq!(
            tracker.next_pts_ns(MediaTime::from_90khz(93_000)),
            33_333_334
        );
        // Backwards timestamp stays strictly monotonic
        assert_eq!(
            tracker.next_pts_ns(MediaTime::from_90khz(91_000)),
            33_333_335
        );
    }
}
