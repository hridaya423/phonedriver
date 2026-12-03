#import "Gesture.h"

#import "Json.h"
#import "Snapshot.h"
#import "XCTestPrivate.h"

static const NSUInteger PUMaxFingers = 5;

// XCTest has the finger up 9 ms after the call plus the path's own length plus up to 25 ms, and finishes about
// 205 ms after that (iPhone 17 Simulator, iOS 26.5, docs/spikes/ios-runner-dispatch.md).
static const NSTimeInterval PULiftMargin = 0.04;

BOOL PUSpinUntil(BOOL (^done)(void), NSTimeInterval timeout)
{
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:timeout];
    while (!done()) {
        if (deadline.timeIntervalSinceNow < 0) return NO;
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, true);
    }
    return YES;
}

// Events are synthesized in the portrait frame whatever the orientation (observed on an iPad Pro 13-inch simulator
// in landscape: a tap at (519, 438) landed at (438, 513) in a 1376 x 1032 app, and the interfaceOrientation of the
// record made no difference). Points arrive in the screen as the app sees it, so they are rotated by the app's
// orientation, not the device's: an app that stays upright on a device turned on its side needs none (observed on
// the iPhone 17 Simulator: after `press landscape` the testbed stayed upright and taps by ref missed). An interface
// orientation has the value of the device orientation that gives it, so one switch serves both. The screen's
// portrait size is read from SpringBoard once, and the orientation once for each gesture, not for each point.
static CGSize PUPortraitSize(void)
{
    static CGSize size;
    if (size.width == 0) {
        CGRect screen = [[XCUIApplication alloc] initWithBundleIdentifier:@"com.apple.springboard"].frame;
        size = CGSizeMake(MIN(screen.size.width, screen.size.height), MAX(screen.size.width, screen.size.height));
    }
    return size;
}

static CGPoint PUPortraitPoint(CGPoint p, long long orientation)
{
    switch (orientation) {
        case UIDeviceOrientationLandscapeLeft: return CGPointMake(PUPortraitSize().width - p.y, p.x);
        case UIDeviceOrientationLandscapeRight: return CGPointMake(p.y, PUPortraitSize().height - p.x);
        case UIDeviceOrientationPortraitUpsideDown:
            return CGPointMake(PUPortraitSize().width - p.x, PUPortraitSize().height - p.y);
        default: return p;
    }
}

// A notification banner is SpringBoard's, so the app's snapshot does not hold it, and it lies over the top of the
// app for about 5 s. A touch that starts under it opens the notification (observed 2026-11-12 on an iPhone 13 Pro
// Max: a tap on a text field at (188, 104) opened Health). Only a touch that starts in the top of the screen pays
// for the look at SpringBoard.
static const CGFloat PUBannerZone = 200;
static const NSTimeInterval PUBannerWait = 8;
// The banner leaves the tree while it still takes touches: on an iOS 27.0 Simulator a tap made as soon as it was gone
// from the tree neither opened it nor reached the app. A touch opened it 7.1 s after it appeared and reached the app
// from 7.7 s.
static const NSTimeInterval PUBannerLeaving = 0.8;

static BOOL PUBannerCovers(CGPoint p)
{
    static XCUIApplication *springboard;
    if (!springboard) springboard = [[XCUIApplication alloc] initWithBundleIdentifier:@"com.apple.springboard"];
    // The banner's element type is BannerNotification on iOS 26.5, so the type is left open.
    XCUIElement *banner = [[springboard descendantsMatchingType:XCUIElementTypeAny] matchingIdentifier:@"NotificationShortLookView"].firstMatch;
    if (!banner.exists) return NO;
    // `banner.frame` records a test failure when the banner leaves between the two reads, and the reply then said
    // the gesture failed although the touch landed (observed 2026-11-13 on an iPhone 13 Pro Max). A snapshot that
    // cannot be taken returns nil instead.
    id<XCUIElementSnapshot> shown = [banner snapshotWithError:NULL];
    return shown && CGRectContainsPoint(shown.frame, p);
}

BOOL PUBannerAt(CGPoint point)
{
    return PUBannerCovers(point);
}

static BOOL PUClearOfBanner(NSArray *pointers, NSError **error)
{
    for (id pointer in pointers) {
        NSArray *points = [pointer isKindOfClass:NSDictionary.class] ? pointer[@"path"] : nil;
        NSDictionary *first = [points isKindOfClass:NSArray.class] ? points.firstObject : nil;
        NSNumber *x = [first isKindOfClass:NSDictionary.class] ? first[@"x"] : nil, *y = [first isKindOfClass:NSDictionary.class] ? first[@"y"] : nil;
        if (![x isKindOfClass:NSNumber.class] || ![y isKindOfClass:NSNumber.class] || y.doubleValue > PUBannerZone) continue;
        CGPoint p = CGPointMake(x.doubleValue, y.doubleValue);
        if (!PUBannerCovers(p)) continue;
        if (!PUSpinUntil(^BOOL { return !PUBannerCovers(p); }, PUBannerWait)) {
            if (error) *error = PUError(PURunnerErrorFailed, @"a notification banner covers this point and did not leave in 8 s; nothing was touched");
            return NO;
        }
        [NSThread sleepForTimeInterval:PUBannerLeaving];
    }
    return YES;
}

static XCPointerEventPath *PUPath(id pointer, long long orientation, double *end, NSError **error)
{
    NSArray *points = [pointer isKindOfClass:NSDictionary.class] ? pointer[@"path"] : nil;
    if (![points isKindOfClass:NSArray.class] || points.count == 0) {
        if (error) *error = PUError(PURunnerErrorBadRequest, @"each pointer needs a non-empty path");
        return nil;
    }
    XCPointerEventPath *path = nil;
    double last = -1;
    for (NSDictionary *p in points) {
        NSNumber *x = p[@"x"], *y = p[@"y"], *t = p[@"t_ms"];
        if (![x isKindOfClass:NSNumber.class] || ![y isKindOfClass:NSNumber.class] || ![t isKindOfClass:NSNumber.class]
            || t.doubleValue < last) {
            if (error) *error = PUError(PURunnerErrorBadRequest, @"path points need numeric x, y and non-decreasing t_ms");
            return nil;
        }
        CGPoint point = PUPortraitPoint(CGPointMake(x.doubleValue, y.doubleValue), orientation);
        double offset = t.doubleValue / 1000.0;
        if (!path) {
            path = [[XCPointerEventPath alloc] initForTouchAtPoint:point offset:offset];
        } else {
            [path moveToPoint:point atOffset:offset];
        }
        last = t.doubleValue;
    }
    [path liftUpAtOffset:last / 1000.0];
    *end = MAX(*end, last / 1000.0);
    return path;
}

@interface PUEvent : NSObject
@property (atomic) BOOL finished;
@property (atomic, nullable) NSError *failure;
@property (nonatomic) NSDate *deadline;
@end

@implementation PUEvent
@end

static PUEvent *PUStart(XCSynthesizedEventRecord *record, NSTimeInterval timeout)
{
    PUEvent *event = [[PUEvent alloc] init];
    event.deadline = [NSDate dateWithTimeIntervalSinceNow:timeout];
    [XCUIDevice.sharedDevice.eventSynthesizer synthesizeEvent:record completion:^(BOOL success, NSError *synthError) {
        event.failure = success ? nil : (synthError ?: PUError(PURunnerErrorFailed, @"event synthesis failed"));
        event.finished = YES;
    }];
    return event;
}

static BOOL PUFinish(PUEvent *event, NSError **error)
{
    if (!PUSpinUntil(^BOOL { return event.finished; }, event.deadline.timeIntervalSinceNow)) {
        if (error) *error = PUError(PURunnerErrorFailed, @"event synthesis did not complete");
        return NO;
    }
    if (event.failure && error) *error = event.failure;
    return event.failure == nil;
}

static PUEvent *PUUnfinished;

BOOL PUDrain(NSError **error)
{
    PUEvent *event = PUUnfinished;
    if (!event) return YES;
    PUUnfinished = nil;
    return PUFinish(event, error);
}

BOOL PUGesture(NSArray *pointers, BOOL early, NSError **error)
{
    if (![pointers isKindOfClass:NSArray.class] || pointers.count == 0 || pointers.count > PUMaxFingers) {
        if (error) *error = PUError(PURunnerErrorBadRequest, @"pointers must hold 1 to 5 paths");
        return NO;
    }
    if (!PUClearOfBanner(pointers, error)) return NO;
    XCSynthesizedEventRecord *record = [[XCSynthesizedEventRecord alloc] initWithName:@"phonedriver gesture"
                                                                 interfaceOrientation:UIInterfaceOrientationPortrait];
    double end = 0;
    XCUIApplication *app = PULastApplication();
    long long orientation = app ? app.interfaceOrientation : XCUIDevice.sharedDevice.orientation;
    for (id pointer in pointers) {
        XCPointerEventPath *path = PUPath(pointer, orientation, &end, error);
        if (!path) return NO;
        [record addPointerEventPath:path];
    }
    PUEvent *event = PUStart(record, end + 10);
    if (early && !PUSpinUntil(^BOOL { return event.finished; }, end + PULiftMargin)) {
        PUUnfinished = event;
        return YES;
    }
    return PUFinish(event, error);
}

BOOL PUSynthesize(XCSynthesizedEventRecord *record, NSTimeInterval timeout, NSError **error)
{
    return PUFinish(PUStart(record, timeout), error);
}
