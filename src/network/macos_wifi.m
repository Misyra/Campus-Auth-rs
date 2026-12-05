// 通过系统框架读取当前 Wi-Fi 名称并处理定位授权。

#include <stdbool.h>

#import <AppKit/AppKit.h>
#import <CoreLocation/CoreLocation.h>
#import <CoreWLAN/CoreWLAN.h>

// 与 macos_wifi.rs 的返回码保持一致。调用方在 AppKit 主线程执行。
enum WifiResult {
    WifiUnavailable,
    WifiAvailable,
    WifiPermissionRequired,
    WifiPermissionRequested,
    WifiPermissionDenied,
};

int campus_macos_wifi_probe(bool request_access, char *buffer, size_t capacity) {
    @autoreleasepool {
        CWInterface *wifi = CWWiFiClient.sharedWiFiClient.interface;
        if (!wifi.powerOn) {
            return WifiUnavailable;
        }
        NSString *ssid = wifi.ssid;
        if (ssid.length > 0 && ![ssid isEqualToString:@"<redacted>"] &&
            ![ssid isEqualToString:@"<hidden>"] &&
            [ssid getCString:buffer maxLength:capacity encoding:NSUTF8StringEncoding]) {
            return WifiAvailable;
        }

        // 授权弹窗由系统异步处理，保留 manager 直到用户作出选择。
        static CLLocationManager *manager;
        if (manager == nil) {
            manager = [CLLocationManager new];
        }
        CLAuthorizationStatus status;
        if (@available(macOS 11.0, *)) {
            status = manager.authorizationStatus;
        } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            status = CLLocationManager.authorizationStatus;
#pragma clang diagnostic pop
        }
        if (status == kCLAuthorizationStatusDenied || status == kCLAuthorizationStatusRestricted) {
            return WifiPermissionDenied;
        }
        if (status != kCLAuthorizationStatusNotDetermined) {
            return WifiUnavailable;
        }
        if (!request_access) {
            return WifiPermissionRequired;
        }
        if (@available(macOS 10.15, *)) {
            NSApplication *app = NSApplication.sharedApplication;
            if (@available(macOS 14.0, *)) {
                [app activate];
            } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
                [app activateIgnoringOtherApps:YES];
#pragma clang diagnostic pop
            }
            [manager requestWhenInUseAuthorization];
            return WifiPermissionRequested;
        }
        return WifiUnavailable;
    }
}
