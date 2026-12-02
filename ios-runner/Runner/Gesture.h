#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

/// Plays the paths. With `early`, returns once the last finger is due to be up, while XCTest still has the event:
/// `PUDrain` then waits for it.
BOOL PUGesture(NSArray *pointers, BOOL early, NSError **error);

/// Waits for an event that `PUGesture` returned before XCTest finished, and fails when XCTest failed it. No other
/// event may be given before: XCTest fails an event given while another plays.
BOOL PUDrain(NSError **error);

/// Whether a notification banner covers the point, for a touch the host sends through the Simulator's HID port.
BOOL PUBannerAt(CGPoint point);

@class XCSynthesizedEventRecord;

BOOL PUSpinUntil(BOOL (^done)(void), NSTimeInterval timeout);

BOOL PUSynthesize(XCSynthesizedEventRecord *record, NSTimeInterval timeout, NSError **error);

NS_ASSUME_NONNULL_END
