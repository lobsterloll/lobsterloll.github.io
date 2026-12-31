use crate::actions::open_target_detailed;
use crate::brain::BrainAction;
use base64::Engine as _;
use chrono::Local;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub enum FastOutcome {
    Reply {
        text: String,
        end_conversation: bool,
        expect_reply: bool,
    },
    Actions {
        text: String,
        actions: Vec<BrainAction>,
    },
    ShowNews,
    CloseNews,
    CloseWidget(String),
    MorningBriefing,
    EodRecap,
    ListReminders,
    ListNotes,
    CheckMail,
    CalendarToday,
    CalendarTomorrow,
    EnableWakeWord,
    DisableWakeWord,
    LearnVoice,
    ForgetVoice,
    SpawnWidget(String),
    MoveWidget {
        target: String,
        position: String,
    },
    WeatherEffects(bool),
    WeatherPreview(String),
    WeatherIntensity(f32),
    ScreenshotVisibility(bool),
    AssistantCursor(bool),
    PilotSafety(bool),
    PhoneCompanion(bool),
    UnpairPhone,
    CursorPreview,
    ClearMath,
    ClipboardInspect { rewrite: bool },
    FileSearch(String),
    CloseFileSearch,
    OpenFileMatch(usize),
    SummarizeFile,
    StopImmediate,
}

pub fn is_stop_command(text: &str) -> bool {
    let cleaned = clean_phrase(text);
    matches!(
        cleaned.as_str(),
        "stop" | "stop now" | "please stop" | "cancel" | "cancel that" | "abort" | "quit" | "halt"
    )
}

pub fn is_end_intent(text: &str) -> bool {
    let cleaned = clean_phrase(text);
    const PHRASES: &[&str] = &[
        "turn back into a dot",
        "back into a dot",
        "done with you",
        "that's all",
        "thats all",
        "you can go now",
        "bye",
        "goodbye",
        "good bye",
        "see you",
        "never mind",
        "nevermind",
        "stop listening",
    ];
    PHRASES.iter().any(|p| cleaned.contains(p))
}

pub fn clean_phrase(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | '-'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

const GSMTC_HEADER: &str = r#"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($WinRtTask, $ResultType) {
    $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
    $netTask = $asTask.Invoke($null, @($WinRtTask))
    $netTask.Wait(-1) | Out-Null
    $netTask.Result
}
$mgr = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType=WindowsRuntime]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
"#;

fn run_gsmtc_ps(body: &str) -> Option<Vec<String>> {
    let ps = format!("{GSMTC_HEADER}\n{body}");
    let utf16: Vec<u8> = ps.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let enc = base64::engine::general_purpose::STANDARD.encode(&utf16);
    let out = Command::new("powershell")
        .args(["-NoProfile", "-EncodedCommand", &enc])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let lines = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    Some(lines)
}

fn gsmtc_control(pause: bool) {
    let action = if pause {
        "if ($pb.PlaybackStatus -eq 'Playing') { Await ($s.TryPauseAsync()) ([bool]) | Out-Null }"
    } else {
        "if ($pb.PlaybackStatus -ne 'Playing') { Await ($s.TryPlayAsync()) ([bool]) | Out-Null }"
    };
    let body = format!(
        "foreach ($s in $mgr.GetSessions()) {{ $pb = $s.GetPlaybackInfo(); {action} }}"
    );
    let _ = run_gsmtc_ps(&body);
}

pub fn gsmtc_pause_playing() -> Option<Vec<String>> {
    let body = r#"
foreach ($s in $mgr.GetSessions()) {
    $pb = $s.GetPlaybackInfo()
    if ($pb.PlaybackStatus -eq 'Playing') {
        $ok = Await ($s.TryPauseAsync()) ([bool])
        if ($ok) { Write-Output $s.SourceAppUserModelId }
    }
}
"#;
    run_gsmtc_ps(body)
}

pub fn gsmtc_resume_sessions(app_ids: &[String]) -> bool {
    if app_ids.is_empty() {
        return true;
    }
    let escaped: Vec<String> = app_ids
        .iter()
        .map(|id| format!("'{}'", id.replace('\'', "''")))
        .collect();
    let body = format!(
        r#"
$targets = @({})
foreach ($s in $mgr.GetSessions()) {{
    if ($targets -contains $s.SourceAppUserModelId) {{
        $pb = $s.GetPlaybackInfo()
        if ($pb.PlaybackStatus -ne 'Playing') {{
            $ok = Await ($s.TryPlayAsync()) ([bool])
            if ($ok) {{ Write-Output $s.SourceAppUserModelId }}
        }}
    }}
}}
"#,
        escaped.join(", ")
    );
    run_gsmtc_ps(&body).is_some()
}

pub fn mute_system_output_fallback(mute: bool) -> Option<i32> {
    let target_mute = if mute { 1 } else { 0 };
    let ps = format!(
        r#"
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolume {{
    int f1(); int f2(); int f3(); int f4(); int f5(); int f6(); int f7(); int f8(); int f9(); int f10();
    int SetMute([MarshalAs(UnmanagedType.Bool)] bool bMute, Guid pguidEventContext);
    int GetMute(out bool pbMute);
}}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice {{ int Activate(ref Guid iid, int clsCtx, IntPtr p, [MarshalAs(UnmanagedType.IUnknown)] out object o); }}
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator {{ int f1(); int GetDefaultAudioEndpoint(int flow, int role, out IMMDevice d); }}
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMDeviceEnumerator {{}}
public class VolUtil {{
    public static int SetMuteState(bool m) {{
        var en = (IMMDeviceEnumerator)(new MMDeviceEnumerator());
        IMMDevice dev; en.GetDefaultAudioEndpoint(0, 1, out dev);
        var iid = new Guid("5CDF2C82-841E-4546-9722-0CF74078229A");
        object o; dev.Activate(ref iid, 23, IntPtr.Zero, out o);
        var ep = (IAudioEndpointVolume)o;
        bool prev; ep.GetMute(out prev);
        ep.SetMute(m, Guid.Empty);
        return prev ? 1 : 0;
    }}
}}
'@
Write-Output ([VolUtil]::SetMuteState([bool]{target_mute}))
"#
    );
    let utf16: Vec<u8> = ps.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let enc = base64::engine::general_purpose::STANDARD.encode(&utf16);
    let out = Command::new("powershell")
        .args(["-NoProfile", "-EncodedCommand", &enc])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse::<i32>().ok()
}

pub fn match_fast_lane(user_text: &str) -> Option<FastOutcome> {
    let cleaned = clean_phrase(user_text);
    if is_stop_command(&cleaned) {
        return Some(FastOutcome::StopImmediate);
    }

    if matches!(
        cleaned.as_str(),
        "what time is it" | "what's the time" | "whats the time" | "tell me the time" | "current time"
    ) {
        let now = Local::now();
        let t = now.format("%I:%M %p").to_string();
        let t_trim = t.trim_start_matches('0');
        return Some(FastOutcome::Reply {
            text: format!("It's {t_trim}."),
            end_conversation: false,
            expect_reply: false,
        });
    }

    if matches!(
        cleaned.as_str(),
        "what day is it"
            | "what's the date"
            | "whats the date"
            | "what is today's date"
            | "what is the date"
    ) {
        let now = Local::now();
        return Some(FastOutcome::Reply {
            text: format!("Today is {}.", now.format("%A, %B %-d")),
            end_conversation: false,
            expect_reply: false,
        });
    }

    if matches!(
        cleaned.as_str(),
        "pause" | "pause video" | "pause the video" | "pause music" | "pause media"
    ) {
        gsmtc_control(true);
        return Some(FastOutcome::Reply {
            text: "Paused.".to_string(),
            end_conversation: false,
            expect_reply: false,
        });
    }

    if matches!(
        cleaned.as_str(),
        "resume"
            | "resume video"
            | "resume the video"
            | "unpause"
            | "play video"
            | "play the video"
            | "play movie"
            | "play the movie"
            | "watch the movie"
            | "watch movie"
    ) {
        gsmtc_control(false);
        return Some(FastOutcome::Reply {
            text: "Enjoy.".to_string(),
            end_conversation: true,
            expect_reply: false,
        });
    }

    if matches!(
        cleaned.as_str(),
        "turn back into a dot"
            | "you can go now"
            | "im done with you for now"
            | "i'm done with you for now"
            | "thats all thanks"
            | "that's all thanks"
            | "bye"
            | "goodbye"
            | "good bye"
            | "see you"
    ) {
        return Some(FastOutcome::Reply {
            text: "Talk to you later.".to_string(),
            end_conversation: true,
            expect_reply: false,
        });
    }

    // Close intent ALWAYS wins over create/show intent
    if cleaned.starts_with("close ")
        || cleaned.starts_with("hide ")
        || cleaned.starts_with("dismiss ")
        || cleaned.starts_with("remove ")
    {
        if cleaned.contains("all widget") || cleaned == "close widgets" || cleaned == "hide widgets" {
            return Some(FastOutcome::CloseWidget("all".to_string()));
        }
        if cleaned.contains("news") {
            return Some(FastOutcome::CloseNews);
        }
        if cleaned.contains("email") || cleaned.contains("mail") {
            return Some(FastOutcome::CloseWidget("email".to_string()));
        }
        if cleaned.contains("calculator") {
            return Some(FastOutcome::CloseWidget("calculator".to_string()));
        }
        if cleaned.contains("timer") {
            return Some(FastOutcome::CloseWidget("timer".to_string()));
        }
        if cleaned.contains("converter") {
            return Some(FastOutcome::CloseWidget("converter".to_string()));
        }
        if cleaned.contains("widget") {
            return Some(FastOutcome::CloseWidget("last".to_string()));
        }
    }

    if matches!(
        cleaned.as_str(),
        "show me today's news"
            | "show me todays news"
            | "show today's news"
            | "show todays news"
            | "show news"
            | "today's news"
            | "todays news"
            | "what's the news"
            | "whats the news"
            | "what is the news"
    ) {
        return Some(FastOutcome::ShowNews);
    }

    if matches!(
        cleaned.as_str(),
        "morning briefing" | "give me my morning briefing" | "daily briefing" | "brief me"
    ) {
        return Some(FastOutcome::MorningBriefing);
    }

    if matches!(
        cleaned.as_str(),
        "end of day recap" | "evening recap" | "daily recap" | "recap my day"
    ) {
        return Some(FastOutcome::EodRecap);
    }

    if matches!(
        cleaned.as_str(),
        "list reminders"
            | "what are my reminders"
            | "show my reminders"
            | "check my reminders"
    ) {
        return Some(FastOutcome::ListReminders);
    }

    if matches!(
        cleaned.as_str(),
        "list notes" | "what are my notes" | "show my notes" | "read my notes"
    ) {
        return Some(FastOutcome::ListNotes);
    }

    if matches!(
        cleaned.as_str(),
        "any new email"
            | "any new emails"
            | "check my mail"
            | "check my email"
            | "check mail"
            | "check email"
            | "check my emails"
    ) {
        return Some(FastOutcome::CheckMail);
    }

    if matches!(
        cleaned.as_str(),
        "what's on my calendar"
            | "whats on my calendar"
            | "what's on my calendar today"
            | "whats on my calendar today"
            | "my calendar today"
            | "check my calendar"
    ) {
        return Some(FastOutcome::CalendarToday);
    }

    if matches!(
        cleaned.as_str(),
        "what's on my calendar tomorrow"
            | "whats on my calendar tomorrow"
            | "my calendar tomorrow"
    ) {
        return Some(FastOutcome::CalendarTomorrow);
    }

    if matches!(
        cleaned.as_str(),
        "turn on wake word" | "enable wake word" | "wake word on" | "hands free on"
    ) {
        return Some(FastOutcome::EnableWakeWord);
    }

    if matches!(
        cleaned.as_str(),
        "turn off wake word" | "disable wake word" | "wake word off" | "mute mic"
    ) {
        return Some(FastOutcome::DisableWakeWord);
    }

    if matches!(
        cleaned.as_str(),
        "learn my voice" | "enroll my voice" | "re enroll my voice" | "reenroll my voice"
    ) {
        return Some(FastOutcome::LearnVoice);
    }

    if matches!(
        cleaned.as_str(),
        "forget my voice" | "delete my voice" | "disable voice id"
    ) {
        return Some(FastOutcome::ForgetVoice);
    }

    // Move / arrange widgets
    if matches!(
        cleaned.as_str(),
        "arrange widgets" | "arrange the widgets" | "tidy widgets" | "organize widgets"
    ) {
        return Some(FastOutcome::MoveWidget {
            target: "all".to_string(),
            position: "arrange".to_string(),
        });
    }
    if (cleaned.starts_with("move ") || cleaned.starts_with("put "))
        && (cleaned.contains("news")
            || cleaned.contains("email")
            || cleaned.contains("mail")
            || cleaned.contains("calculator")
            || cleaned.contains("timer")
            || cleaned.contains("converter")
            || cleaned.contains("widget"))
    {
        let subject = cleaned
            .split(" under ")
            .next()
            .and_then(|s| s.split(" below ").next())
            .and_then(|s| s.split(" above ").next())
            .and_then(|s| s.split(" beside ").next())
            .and_then(|s| s.split(" to ").next())
            .unwrap_or(&cleaned);
        let target = if subject.contains("news") {
            "news"
        } else if subject.contains("email") || subject.contains("mail") {
            "email"
        } else if subject.contains("calculator") {
            "calculator"
        } else if subject.contains("timer") {
            "timer"
        } else if subject.contains("converter") {
            "converter"
        } else {
            "last"
        };
        let position = if cleaned.contains("under news") || cleaned.contains("below news") {
            "under:news"
        } else if cleaned.contains("under email") || cleaned.contains("below email") {
            "under:email"
        } else if cleaned.contains("under calculator") || cleaned.contains("below calculator") {
            "under:calculator"
        } else if cleaned.contains("top right") || cleaned.contains("top-right") {
            "top_right"
        } else if cleaned.contains("top left") || cleaned.contains("top-left") {
            "top_left"
        } else if cleaned.contains("bottom right") || cleaned.contains("bottom-right") {
            "bottom_right"
        } else if cleaned.contains("bottom left") || cleaned.contains("bottom-left") {
            "bottom_left"
        } else if cleaned.contains("center") || cleaned.contains("middle") {
            "center"
        } else if cleaned.contains("left") {
            "left"
        } else if cleaned.contains("right") {
            "right"
        } else if cleaned.contains("top") {
            "top"
        } else if cleaned.contains("bottom") {
            "bottom"
        } else {
            "arrange"
        };
        return Some(FastOutcome::MoveWidget {
            target: target.to_string(),
            position: position.to_string(),
        });
    }

    if matches!(
        cleaned.as_str(),
        "make me a notes widget" | "make a notes widget" | "open notes widget" | "notes widget"
    ) {
        return Some(FastOutcome::SpawnWidget("notes".to_string()));
    }

    if matches!(
        cleaned.as_str(),
        "make me a calculator" | "make a calculator" | "open calculator widget" | "calculator widget"
    ) {
        return Some(FastOutcome::SpawnWidget("calculator".to_string()));
    }

    if matches!(
        cleaned.as_str(),
        "make me a timer" | "make a timer" | "timer widget"
    ) {
        return Some(FastOutcome::SpawnWidget("timer".to_string()));
    }

    if matches!(
        cleaned.as_str(),
        "make me a converter" | "make a unit converter" | "unit converter widget"
    ) {
        return Some(FastOutcome::SpawnWidget("converter".to_string()));
    }

    if matches!(
        cleaned.as_str(),
        "weather effects off" | "turn off weather effects" | "disable weather effects"
    ) {
        return Some(FastOutcome::WeatherEffects(false));
    }

    if matches!(
        cleaned.as_str(),
        "weather effects on" | "turn on weather effects" | "enable weather effects"
    ) {
        return Some(FastOutcome::WeatherEffects(true));
    }

    if matches!(
        cleaned.as_str(),
        "weather auto" | "real weather" | "auto weather" | "reset weather"
    ) {
        return Some(FastOutcome::WeatherPreview("auto".to_string()));
    }

    if matches!(
        cleaned.as_str(),
        "show sunny" | "preview sunny" | "sunny weather" | "show sun"
    ) {
        return Some(FastOutcome::WeatherPreview("sunny".to_string()));
    }
    if matches!(
        cleaned.as_str(),
        "show partly cloudy" | "preview partly cloudy"
    ) {
        return Some(FastOutcome::WeatherPreview("partly_cloudy".to_string()));
    }
    if matches!(
        cleaned.as_str(),
        "show cloudy" | "preview cloudy" | "cloudy weather" | "show clouds"
    ) {
        return Some(FastOutcome::WeatherPreview("cloudy".to_string()));
    }
    if matches!(
        cleaned.as_str(),
        "show rain" | "preview rain" | "rain weather"
    ) {
        return Some(FastOutcome::WeatherPreview("rain".to_string()));
    }
    if matches!(
        cleaned.as_str(),
        "show snow" | "preview snow" | "snow weather"
    ) {
        return Some(FastOutcome::WeatherPreview("snow".to_string()));
    }
    if matches!(
        cleaned.as_str(),
        "show fog" | "preview fog" | "fog weather"
    ) {
        return Some(FastOutcome::WeatherPreview("fog".to_string()));
    }
    if matches!(
        cleaned.as_str(),
        "show night" | "show clear night" | "preview night" | "night weather"
    ) {
        return Some(FastOutcome::WeatherPreview("clear_night".to_string()));
    }
    if matches!(
        cleaned.as_str(),
        "weather stronger" | "stronger weather" | "more weather" | "increase weather"
    ) {
        return Some(FastOutcome::WeatherIntensity(0.35));
    }
    if matches!(
        cleaned.as_str(),
        "weather weaker" | "weaker weather" | "less weather" | "subtle weather"
    ) {
        return Some(FastOutcome::WeatherIntensity(-0.35));
    }
    if matches!(
        cleaned.as_str(),
        "hide from screenshots" | "hide in screenshots" | "hide overlay from screenshots"
    ) {
        return Some(FastOutcome::ScreenshotVisibility(true));
    }
    if matches!(
        cleaned.as_str(),
        "show in screenshots" | "visible in screenshots" | "show overlay in screenshots"
    ) {
        return Some(FastOutcome::ScreenshotVisibility(false));
    }

    if matches!(
        cleaned.as_str(),
        "show cursor" | "preview cursor" | "show golden cursor" | "test cursor"
    ) {
        return Some(FastOutcome::CursorPreview);
    }
    if matches!(
        cleaned.as_str(),
        "cursor on" | "turn on cursor" | "enable cursor" | "assistant cursor on"
    ) {
        return Some(FastOutcome::AssistantCursor(true));
    }
    if matches!(
        cleaned.as_str(),
        "cursor off" | "turn off cursor" | "disable cursor" | "hide cursor" | "assistant cursor off"
    ) {
        return Some(FastOutcome::AssistantCursor(false));
    }

    if matches!(
        cleaned.as_str(),
        "pilot safety on" | "turn on pilot safety" | "enable pilot safety"
    ) {
        return Some(FastOutcome::PilotSafety(true));
    }
    if matches!(
        cleaned.as_str(),
        "pilot safety off" | "turn off pilot safety" | "disable pilot safety"
    ) {
        return Some(FastOutcome::PilotSafety(false));
    }

    if matches!(
        cleaned.as_str(),
        "phone companion on" | "enable phone companion" | "turn on phone companion" | "turn phone companion on"
    ) {
        return Some(FastOutcome::PhoneCompanion(true));
    }
    if matches!(
        cleaned.as_str(),
        "phone companion off" | "disable phone companion" | "turn off phone companion" | "turn phone companion off"
    ) {
        return Some(FastOutcome::PhoneCompanion(false));
    }
    if matches!(
        cleaned.as_str(),
        "unpair phone" | "forget phone" | "disconnect phone" | "unpair my phone"
    ) {
        return Some(FastOutcome::UnpairPhone);
    }

    if matches!(
        cleaned.as_str(),
        "clear math" | "clear drawing" | "hide math"
    ) {
        return Some(FastOutcome::ClearMath);
    }

    if let Some((reply_text, action)) = match_game_fast_lane(&cleaned) {
        return Some(FastOutcome::Actions {
            text: reply_text.to_string(),
            actions: vec![action],
        });
    }

    if matches!(cleaned.as_str(), "close files" | "close file search" | "close search" | "hide files") {
        return Some(FastOutcome::CloseFileSearch);
    }
    if cleaned.contains("what did i copy")
        || cleaned.contains("what is on my clipboard")
        || cleaned.contains("whats on my clipboard")
        || cleaned.contains("summarize what i copied")
        || cleaned.contains("summarize my clipboard")
        || cleaned.contains("summarize clipboard")
        || cleaned.contains("explain what i copied")
        || cleaned.contains("explain my clipboard")
    {
        return Some(FastOutcome::ClipboardInspect { rewrite: false });
    }
    if cleaned.starts_with("rewrite this")
        || cleaned.starts_with("rewrite what i copied")
        || cleaned.starts_with("rewrite my clipboard")
        || cleaned.contains("make what i copied")
        || cleaned.contains("make my clipboard")
    {
        return Some(FastOutcome::ClipboardInspect { rewrite: true });
    }
    if matches!(
        cleaned.as_str(),
        "summarize this file" | "summarize the file" | "summarize selected file" | "summarize the selected file" | "what is in this file" | "whats in this file"
    ) {
        return Some(FastOutcome::SummarizeFile);
    }
    if cleaned.starts_with("open the first")
        || cleaned == "open first"
        || cleaned == "open number 1"
        || cleaned == "open number one"
    {
        return Some(FastOutcome::OpenFileMatch(0));
    }
    if cleaned.starts_with("open the second")
        || cleaned == "open second"
        || cleaned == "open number 2"
        || cleaned == "open number two"
    {
        return Some(FastOutcome::OpenFileMatch(1));
    }
    if cleaned.starts_with("open the third")
        || cleaned == "open third"
        || cleaned == "open number 3"
        || cleaned == "open number three"
    {
        return Some(FastOutcome::OpenFileMatch(2));
    }
    if cleaned.starts_with("find that ")
        || cleaned.starts_with("find my ")
        || cleaned.starts_with("find file ")
        || cleaned.starts_with("find the file ")
        || cleaned.starts_with("where is ")
    {
        return Some(FastOutcome::FileSearch(user_text.to_string()));
    }

    for prefix in ["open ", "launch ", "start "] {
        if let Some(rest) = cleaned.strip_prefix(prefix) {
            let mut target = rest.trim();
            for lead in ["my ", "the "] {
                if let Some(r) = target.strip_prefix(lead) {
                    target = r.trim();
                }
            }
            if target.is_empty()
                || target.contains(" and ")
                || target.contains(" then ")
                || target.contains(" to ")
            {
                return None;
            }
            let (ok, detail) = open_target_detailed(target);
            if !ok {
                return Some(FastOutcome::Reply {
                    text: format!("{detail} Would you like me to open another app instead?"),
                    end_conversation: false,
                    expect_reply: true,
                });
            }
            let is_game = matches!(target, "minecraft" | "roblox");
            let msg = if is_game {
                if detail.starts_with("Switched to") {
                    format!("{detail}.")
                } else {
                    format!("Opening {target}.")
                }
            } else if detail.starts_with("Switched to") {
                format!("{detail}. What would you like to do next?")
            } else {
                format!("Opening {target}. What would you like to do next?")
            };
            return Some(FastOutcome::Reply {
                text: msg,
                end_conversation: is_game,
                expect_reply: !is_game,
            });
        }
    }

    None
}

fn match_game_fast_lane(cleaned: &str) -> Option<(&'static str, BrainAction)> {
    let act = match cleaned {
        "walk" | "walk forward" | "keep walking" | "go forward" => (
            "Walking forward.",
            BrainAction {
                kind: "hold_start".into(),
                keys: vec!["w".into()],
                ..Default::default()
            },
        ),
        "sprint" | "run" | "keep running" => (
            "Sprinting.",
            BrainAction {
                kind: "hold_start".into(),
                keys: vec!["w".into(), "t".into()],
                ..Default::default()
            },
        ),
        "walk back" | "back up" | "walk backward" => (
            "Walking back.",
            BrainAction {
                kind: "hold_start".into(),
                keys: vec!["s".into()],
                ..Default::default()
            },
        ),
        "jump" => (
            "Jumping.",
            BrainAction {
                kind: "keys".into(),
                keys: vec!["space".into()],
                ..Default::default()
            },
        ),
        "sneak" | "crouch" => (
            "Sneaking.",
            BrainAction {
                kind: "hold_start".into(),
                keys: vec!["shift".into()],
                ..Default::default()
            },
        ),
        "keep mining" | "auto mine" => (
            "Mining.",
            BrainAction {
                kind: "hold_start".into(),
                mouse: "left".into(),
                ..Default::default()
            },
        ),
        "turn left" | "look left" => (
            "Turning left.",
            BrainAction {
                kind: "camera".into(),
                yaw_degrees: -45.0,
                ..Default::default()
            },
        ),
        "turn right" | "look right" => (
            "Turning right.",
            BrainAction {
                kind: "camera".into(),
                yaw_degrees: 45.0,
                ..Default::default()
            },
        ),
        "turn around" => (
            "Turning around.",
            BrainAction {
                kind: "camera".into(),
                yaw_degrees: 180.0,
                ..Default::default()
            },
        ),
        "look up" => (
            "Looking up.",
            BrainAction {
                kind: "camera".into(),
                pitch_degrees: -30.0,
                ..Default::default()
            },
        ),
        "look down" => (
            "Looking down.",
            BrainAction {
                kind: "camera".into(),
                pitch_degrees: 30.0,
                ..Default::default()
            },
        ),
        "open inventory" | "close inventory" => (
            "Toggling inventory.",
            BrainAction {
                kind: "keys".into(),
                keys: vec!["e".into()],
                ..Default::default()
            },
        ),
        _ => return None,
    };
    Some(act)
}
