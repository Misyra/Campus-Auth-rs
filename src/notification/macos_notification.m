// 使用系统 UserNotifications 投递通知。独立应用身份允许系统识别便携版。

#import <AppKit/AppKit.h>
#import <CoreServices/CoreServices.h>
#import <UserNotifications/UserNotifications.h>

// 与 macos.rs 的返回码保持一致。标准输入仅传本次事件的标题和正文。
enum NotificationResult {
    NotificationSubmitted = 0,
    NotificationPermissionRequired = 2,
    NotificationPermissionDenied = 3,
    NotificationPresentationDisabled = 4,
    NotificationUnavailable = 5,
    NotificationRegistrationFailed = 6,
};

API_AVAILABLE(macos(10.14))
static void submit(UNUserNotificationCenter *center, NSString *title, NSString *body) {
    UNMutableNotificationContent *content = [UNMutableNotificationContent new];
    content.title = title;
    content.body = body;
    UNNotificationRequest *request =
        [UNNotificationRequest requestWithIdentifier:NSUUID.UUID.UUIDString
                                             content:content
                                             trigger:nil];
    [center addNotificationRequest:request withCompletionHandler:^(NSError *error) {
        if ([error.domain isEqualToString:UNErrorDomain] && error.code == UNErrorCodeNotificationsNotAllowed) {
            exit(NotificationPermissionDenied);
        }
        exit(error == nil ? NotificationSubmitted : NotificationUnavailable);
    }];
}

API_AVAILABLE(macos(10.14))
static void send_notification(NSString *title, NSString *body, BOOL request_permission) {
    UNUserNotificationCenter *center = UNUserNotificationCenter.currentNotificationCenter;
    [center getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        if (settings.authorizationStatus == UNAuthorizationStatusDenied) {
            exit(NotificationPermissionDenied);
        }
        if (settings.authorizationStatus == UNAuthorizationStatusNotDetermined) {
            if (!request_permission) {
                exit(NotificationPermissionRequired);
            }
            [center requestAuthorizationWithOptions:UNAuthorizationOptionAlert
                                 completionHandler:^(BOOL granted, NSError *error) {
                if (error != nil || !granted) {
                    exit(error == nil ? NotificationPermissionDenied : NotificationUnavailable);
                }
                send_notification(title, body, NO);
            }];
            return;
        }
        if (settings.alertSetting != UNNotificationSettingEnabled &&
            settings.notificationCenterSetting != UNNotificationSettingEnabled) {
            exit(NotificationPresentationDisabled);
        }
        submit(center, title, body);
    }];
}

int main(void) {
    @autoreleasepool {
        if (@available(macOS 10.14, *)) {
            NSData *input = NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
            NSDictionary *payload = [NSJSONSerialization JSONObjectWithData:input options:0 error:NULL];
            if (![payload isKindOfClass:NSDictionary.class] ||
                ![payload[@"title"] isKindOfClass:NSString.class] ||
                ![payload[@"body"] isKindOfClass:NSString.class]) {
                return NotificationUnavailable;
            }
            // 便携目录并非预安装位置，通知服务需要先通过 Launch Services 找到应用包。
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            OSStatus registration = LSRegisterURL((__bridge CFURLRef)NSBundle.mainBundle.bundleURL, true);
#pragma clang diagnostic pop
            if (registration != noErr) {
                return NotificationRegistrationFailed;
            }
            [NSApplication sharedApplication];
            send_notification(payload[@"title"], payload[@"body"], [payload[@"request_permission"] boolValue]);
            [NSApp run];
        }
        return NotificationUnavailable;
    }
}
