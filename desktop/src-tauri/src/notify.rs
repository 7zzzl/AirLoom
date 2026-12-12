//! Native Windows toast notifications for mirrored phone notifications.

use airloom_core::NotificationMsg;
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;

pub fn show(app: &AppHandle, notification: &NotificationMsg) {
    let title = if notification.title.trim().is_empty() {
        notification.package.clone()
    } else {
        notification.title.clone()
    };
    let body = notification.body.clone();
    let builder = app
        .notification()
        .builder()
        .title(title)
        .body(body);
    let _ = builder.show();
}
