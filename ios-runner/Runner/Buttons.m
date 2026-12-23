#import "Buttons.h"

#import "Gesture.h"
#import "Json.h"
#import "Snapshot.h"
#import "XCTestPrivate.h"

// XCUIDevice's orientation setter waits for the app in front to go idle, and Safari after it opened a page did not:
// each turn took 60 s (iOS 27.0 Simulator). The daemon proxy only turns the device, and the host waits for the screen.
static BOOL PUTurn(UIDeviceOrientation orientation, NSError **error)
{
    __block BOOL finished = NO;
    __block NSError *failure = nil;
    [XCTRunnerDaemonSession.sharedSession.daemonProxy _XCT_updateDeviceOrientation:orientation
                                                                        completion:^(NSError *turnError) {
                                                                            failure = turnError;
                                                                            finished = YES;
                                                                        }];
    if (!PUSpinUntil(^BOOL { return finished; }, 10)) {
        if (error) *error = PUError(PURunnerErrorFailed, @"the system did not answer the request to turn the device");
        return NO;
    }
    if (failure && error) {
        *error = PUError(PURunnerErrorFailed,
                         [NSString stringWithFormat:@"Failed to turn the device: %@", failure.localizedDescription]);
    }
    return !failure;
}

#if !TARGET_OS_SIMULATOR
// XCTest's press of the home button took 490 ms to return and had the home screen in front after 930 to 956, its bare
// event no less; opened like an app, the home screen was there after 662 to 668 (iPhone 13 Pro Max, iOS 27.0.1,
// decision D1388).
static BOOL PUWentHome(void)
{
    NSString *home = @"com.apple.springboard";
    BOOL (^there)(void) = ^BOOL { return [PUFront(nil)[@"app"][@"bundle_id"] isEqualToString:home]; };
    if (there()) return NO;
    PUOpenApp(home);
    return PUSpinUntil(there, 1.5);
}
#endif

BOOL PUButton(NSString *name, NSError **error)
{
    XCUIDevice *device = XCUIDevice.sharedDevice;
    if ([name isEqualToString:@"home"]) {
#if !TARGET_OS_SIMULATOR
        if (PUWentHome()) return YES;
#endif
        [device pressButton:XCUIDeviceButtonHome];
    } else if ([name isEqualToString:@"lock"]) {
        [device pressLockButton];
    } else if ([name isEqualToString:@"volume_up"] || [name isEqualToString:@"volume_down"]) {
#if TARGET_OS_SIMULATOR
        if (error) *error = PUError(PURunnerErrorUnsupported, @"the Simulator has no volume buttons");
        return NO;
#else
        [device pressButton:[name isEqualToString:@"volume_up"] ? XCUIDeviceButtonVolumeUp : XCUIDeviceButtonVolumeDown];
#endif
    } else if ([name isEqualToString:@"landscape"]) {
        return PUTurn(UIDeviceOrientationLandscapeLeft, error);
    } else if ([name isEqualToString:@"portrait"]) {
        return PUTurn(UIDeviceOrientationPortrait, error);
    } else {
        if (error) *error = PUError(PURunnerErrorBadRequest, [NSString stringWithFormat:@"unknown button %@", name]);
        return NO;
    }
    return YES;
}

// XCUISystem's openURL:, and the session's own open call, write the address into XCTest's activity log: the
// runner's log and its result bundle, where no mask reaches. The daemon proxy under them writes nothing
// (Xcode 27.0, seen on a Simulator 2026-12-02).
BOOL PUOpenURL(NSURL *url, NSError **error)
{
    __block BOOL finished = NO;
    __block BOOL opened = NO;
    __block NSError *failure = nil;
    [XCTRunnerDaemonSession.sharedSession.daemonProxy
        _XCT_openDefaultApplicationForURL:url
                               completion:^(BOOL success, NSError *openError) {
                                   opened = success;
                                   failure = openError;
                                   finished = YES;
                               }];
    if (!PUSpinUntil(^BOOL { return finished; }, 30)) {
        if (error) *error = PUError(PURunnerErrorFailed, @"the system did not answer the request to open the URL");
        return NO;
    }
    if (!opened && error) {
        *error = PUError(PURunnerErrorFailed, [NSString stringWithFormat:@"Failed to open the default app for a URL: %@",
                                                                         failure.localizedDescription]);
    }
    return opened;
}

// XCUIApplication's own calls sleep about a second: on an iPhone 13 Pro Max (iOS 27.0.1) `activate` took 1,250 ms to
// open an app and `terminate` 1,034 to end one, where these had it in front in 100 and gone in 105 (decision D1379).
void PUOpenApp(NSString *bundleId)
{
    Class workspace = NSClassFromString(@"LSApplicationWorkspace");
    if ([[workspace defaultWorkspace] openApplicationWithBundleID:bundleId]) return;
    [[[XCUIApplication alloc] initWithBundleIdentifier:bundleId] activate];
}

BOOL PUEndApp(NSString *bundleId)
{
    XCUIApplication *app = [[XCUIApplication alloc] initWithBundleIdentifier:bundleId];
    BOOL (^gone)(void) = ^BOOL { return app.state == XCUIApplicationStateNotRunning; };
    if (gone()) return YES;
    [XCTRunnerDaemonSession.sharedSession terminateApplicationWithBundleID:bundleId pid:app.processID completion:^{}];
    if (PUSpinUntil(gone, 1)) return YES;
    [app terminate];
    return gone();
}
