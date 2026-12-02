#import "Buttons.h"

#import "Gesture.h"
#import "Json.h"
#import "XCTestPrivate.h"

BOOL PUButton(NSString *name, NSError **error)
{
    XCUIDevice *device = XCUIDevice.sharedDevice;
    if ([name isEqualToString:@"home"]) {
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
        device.orientation = UIDeviceOrientationLandscapeLeft;
    } else if ([name isEqualToString:@"portrait"]) {
        device.orientation = UIDeviceOrientationPortrait;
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
