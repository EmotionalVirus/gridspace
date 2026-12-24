//! Windows toast notifications for panes that finish or need you while
//! gridspace is in the background.
//!
//! An unpackaged program needs a registered AppUserModelID to show toasts.
//! gridspace registers its own under HKCU\Software\Classes\AppUserModelId
//! (DisplayName + IconUri), the way the Windows Community Toolkit does for
//! unpackaged apps, so no Start-menu shortcut property is needed.
//!
//! Clicking a toast while gridspace runs sends the pane id to `clicks()`.

use iced::futures::{SinkExt, Stream};
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use windows::core::{Ref, HSTRING};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier};

pub const AUMID: &str = "EmotionalVirus.gridspace";
const GROUP: &str = "gridspace";
/// Test runs use their own group so their cleanup leaves real toasts alone.
const TEST_GROUP: &str = "gridspace-test";

/// Where a clicked toast reports its pane (set by `clicks()`).
static CLICKED: Mutex<Option<UnboundedSender<u64>>> = Mutex::new(None);

pub struct Toaster {
    notifier: ToastNotifier,
    /// Kept alive so their Activated handler still fires; one per pane.
    shown: HashMap<u64, ToastNotification>,
    /// Test mode: no banner (straight to the notification list), own group.
    quiet: bool,
    pub sent: usize,
}

impl Toaster {
    /// Registers gridspace's app id (icon written next to the hook files) and
    /// makes a notifier. Safe to call on every start.
    pub fn new(icon_png: &[u8], quiet: bool) -> windows::core::Result<Self> {
        let dir = crate::hooks::data_dir();
        let icon = dir.join("icon.png");
        if std::fs::read(&icon).ok().as_deref() != Some(icon_png) {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(&icon, icon_png);
        }
        let key = windows_registry::CURRENT_USER.create(format!(r"Software\Classes\AppUserModelId\{AUMID}"))?;
        key.set_string("DisplayName", "gridspace")?;
        key.set_string("IconUri", icon.display().to_string())?;
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
        Ok(Self { notifier, shown: HashMap::new(), quiet, sent: 0 })
    }

    fn group(&self) -> &'static str {
        if self.quiet {
            TEST_GROUP
        } else {
            GROUP
        }
    }

    /// Shows (or replaces) the toast for `pane`.
    pub fn show(&mut self, pane: u64, title: &str, body: &str) -> windows::core::Result<()> {
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from(toast_xml(pane, title, body)))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        toast.SetTag(&HSTRING::from(pane.to_string()))?;
        toast.SetGroup(&HSTRING::from(self.group()))?;
        toast.SetSuppressPopup(self.quiet)?;
        toast.Activated(&TypedEventHandler::new(move |_: Ref<ToastNotification>, _: Ref<windows::core::IInspectable>| {
            if let Some(tx) = CLICKED.lock().ok().and_then(|g| g.clone()) {
                let _ = tx.send(pane);
            }
            Ok(())
        }))?;
        self.notifier.Show(&toast)?;
        self.shown.insert(pane, toast);
        self.sent += 1;
        Ok(())
    }

    /// Takes gridspace's toasts out of the notification list (the window is
    /// in front again, so the inbox shows the same thing).
    pub fn clear(&mut self) {
        self.shown.clear();
        if let Ok(h) = ToastNotificationManager::History() {
            let _ = h.RemoveGroupWithId(&HSTRING::from(self.group()), &HSTRING::from(AUMID));
        }
    }

    /// How many of gridspace's toasts are in the notification list (tests).
    pub fn in_history(&self) -> usize {
        ToastNotificationManager::History()
            .and_then(|h| h.GetHistoryWithId(&HSTRING::from(AUMID)))
            .and_then(|v| v.Size())
            .map(|n| n as usize)
            .unwrap_or(0)
    }
}

fn toast_xml(pane: u64, title: &str, body: &str) -> String {
    format!(
        r#"<toast launch="pane={pane}"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual></toast>"#,
        escape(title),
        escape(body)
    )
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\n' => {}
            c => out.push(c),
        }
    }
    out
}

/// Pane ids of clicked toasts.
pub fn clicks() -> impl Stream<Item = u64> {
    iced::stream::channel(16, async move |mut out| {
        let (tx, mut rx) = unbounded_channel();
        if let Ok(mut g) = CLICKED.lock() {
            *g = Some(tx);
        }
        while let Some(pane) = rx.recv().await {
            let _ = out.send(pane).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_text_is_escaped() {
        let xml = toast_xml(4, "Done · Work pane 4", "fix <b> & \"quote\"\u{7}");
        assert!(xml.contains("fix &lt;b&gt; &amp; &quot;quote&quot;</text>"));
        assert!(xml.contains(r#"launch="pane=4""#));
        let doc = XmlDocument::new().unwrap();
        doc.LoadXml(&HSTRING::from(xml)).unwrap();
    }
}
