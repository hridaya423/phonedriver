// cmio: the screen of an iPhone or iPad on a USB cable as QuickTime sees it, through CoreMediaIO's screen capture
// devices, with nothing installed on the device (decision D1157). phonedriver compiles it with Xcode's clang on first
// use and talks to it over stdin and stdout.
//
//   cmio list <wait ms>                          the screen capture devices that showed up within the wait
//   cmio capture <id> <png|jpeg|bgra> <scale>    the device whose AVCaptureDevice uniqueID is <id>, its pictures
//                                                scaled by <scale> (0 < scale <= 1)
//
// stdout carries records and nothing else: a kind byte, a 4-byte big-endian length, then that many bytes.
//   'J'  a JSON object. list: {"ok":true,"devices":[{"id","name","model"}]}. capture: {"ok":true,"w","h"} once the
//        first picture came. Either: {"ok":false,"error","code"} before it exits 1, code "permission" when macOS
//        does not let this process use capture devices and "no_device" when the id is not among them.
//   'P'  a PNG.  'K'  a JPEG.
//   'B'  raw BGRA: width, height and bytes per row as 4-byte big-endian numbers, then the rows.
// capture: each line on stdin asks for the newest picture and gets one picture record. It stops the session and
// exits 0 at the end of stdin or on SIGTERM.

#import <AVFoundation/AVFoundation.h>
#import <CoreMediaIO/CMIOHardware.h>
#import <CoreVideo/CoreVideo.h>
#import <ImageIO/ImageIO.h>
#import <arpa/inet.h>
#import <os/lock.h>
#import <stdio.h>

static void CMWrite(uint8_t kind, NSData *payload)
{
    uint8_t head[5] = {kind};
    uint32_t length = htonl((uint32_t)payload.length);
    memcpy(head + 1, &length, sizeof length);
    fwrite(head, 1, sizeof head, stdout);
    fwrite(payload.bytes, 1, payload.length, stdout);
    fflush(stdout);
}

static void CMJSON(NSDictionary *object)
{
    CMWrite('J', [NSJSONSerialization dataWithJSONObject:object options:0 error:NULL]);
}

static void CMFail(NSString *code, NSString *error)
{
    CMJSON(@{@"ok": @NO, @"code": code, @"error": error});
    exit(1);
}

// iOS devices are offered as capture devices only once a process asks for them.
static void CMAllowScreenCaptureDevices(void)
{
    CMIOObjectPropertyAddress property = {kCMIOHardwarePropertyAllowScreenCaptureDevices,
                                          kCMIOObjectPropertyScopeGlobal, kCMIOObjectPropertyElementMain};
    UInt32 allow = 1;
    OSStatus status =
        CMIOObjectSetPropertyData(kCMIOObjectSystemObject, &property, 0, NULL, sizeof allow, &allow);
    if (status != 0) CMFail(@"cmio", [NSString stringWithFormat:@"CoreMediaIO refused screen capture devices (%d)", status]);
}

static NSArray<AVCaptureDevice *> *CMDevices(void)
{
    AVCaptureDeviceType external;
    if (@available(macOS 14.0, *)) {
        external = AVCaptureDeviceTypeExternal;
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        external = AVCaptureDeviceTypeExternalUnknown;
#pragma clang diagnostic pop
    }
    return [AVCaptureDeviceDiscoverySession discoverySessionWithDeviceTypes:@[external]
                                                                  mediaType:AVMediaTypeMuxed
                                                                   position:AVCaptureDevicePositionUnspecified]
        .devices;
}

// Devices arrive through notifications on the main run loop, a second or more after they are allowed.
static NSArray<AVCaptureDevice *> *CMWaitForDevices(double seconds, NSString *wanted)
{
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:seconds];
    NSArray<AVCaptureDevice *> *devices = CMDevices();
    while ([until timeIntervalSinceNow] > 0) {
        if (wanted && [[devices valueForKey:@"uniqueID"] containsObject:wanted]) break;
        [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.1]];
        devices = CMDevices();
    }
    return devices;
}

static void CMAskPermission(void)
{
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
    if (status == AVAuthorizationStatusNotDetermined) {
        __block BOOL granted = NO, answered = NO;
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo
                                 completionHandler:^(BOOL ok) {
                                     granted = ok;
                                     answered = YES;
                                 }];
        NSDate *until = [NSDate dateWithTimeIntervalSinceNow:60];
        while (!answered && [until timeIntervalSinceNow] > 0) {
            [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.1]];
        }
        status = granted ? AVAuthorizationStatusAuthorized : AVAuthorizationStatusDenied;
    }
    if (status != AVAuthorizationStatusAuthorized) {
        CMFail(@"permission", @"macOS does not let this process use capture devices: allow the app that runs phonedriver "
                              @"under System Settings, Privacy & Security, Camera");
    }
}

@interface CMSink : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate>
@end

@implementation CMSink {
    os_unfair_lock _lock;
    CVPixelBufferRef _latest;
    dispatch_semaphore_t _first;
}

- (instancetype)init
{
    if ((self = [super init])) {
        _lock = OS_UNFAIR_LOCK_INIT;
        _first = dispatch_semaphore_create(0);
    }
    return self;
}

- (void)captureOutput:(AVCaptureOutput *)output
    didOutputSampleBuffer:(CMSampleBufferRef)sample
           fromConnection:(AVCaptureConnection *)connection
{
    CVPixelBufferRef picture = CMSampleBufferGetImageBuffer(sample);
    if (!picture) return;
    CVPixelBufferRetain(picture);
    os_unfair_lock_lock(&_lock);
    CVPixelBufferRef old = _latest;
    _latest = picture;
    os_unfair_lock_unlock(&_lock);
    if (old) CVPixelBufferRelease(old);
    else dispatch_semaphore_signal(_first);
}

- (BOOL)waitForFirst:(double)seconds
{
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while ([until timeIntervalSinceNow] > 0) {
        if (dispatch_semaphore_wait(_first, DISPATCH_TIME_NOW) == 0) return YES;
        [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
    }
    return NO;
}

- (CVPixelBufferRef)copyLatest
{
    os_unfair_lock_lock(&_lock);
    CVPixelBufferRef picture = _latest ? CVPixelBufferRetain(_latest) : NULL;
    os_unfair_lock_unlock(&_lock);
    return picture;
}
@end

static CGImageRef CMImage(CVPixelBufferRef picture, double scale)
{
    CVPixelBufferLockBaseAddress(picture, kCVPixelBufferLock_ReadOnly);
    size_t w = CVPixelBufferGetWidth(picture), h = CVPixelBufferGetHeight(picture);
    CGColorSpaceRef rgb = CGColorSpaceCreateDeviceRGB();
    CGBitmapInfo layout = kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little;
    CGContextRef source = CGBitmapContextCreate(CVPixelBufferGetBaseAddress(picture), w, h, 8,
                                                CVPixelBufferGetBytesPerRow(picture), rgb, layout);
    CGImageRef image = source ? CGBitmapContextCreateImage(source) : NULL;
    CGContextRelease(source);
    CVPixelBufferUnlockBaseAddress(picture, kCVPixelBufferLock_ReadOnly);
    if (image && scale < 1) {
        size_t sw = MAX(1, (size_t)lround(w * scale)), sh = MAX(1, (size_t)lround(h * scale));
        CGContextRef scaled = CGBitmapContextCreate(NULL, sw, sh, 8, 0, rgb, layout);
        if (!scaled) {
            CGImageRelease(image);
            image = NULL;
        } else {
            CGContextSetInterpolationQuality(scaled, kCGInterpolationHigh);
            CGContextDrawImage(scaled, CGRectMake(0, 0, sw, sh), image);
            CGImageRelease(image);
            image = CGBitmapContextCreateImage(scaled);
            CGContextRelease(scaled);
        }
    }
    CGColorSpaceRelease(rgb);
    return image;
}

static void CMSend(CGImageRef image, NSString *format)
{
    if ([format isEqual:@"bgra"]) {
        CFDataRef pixels = CGDataProviderCopyData(CGImageGetDataProvider(image));
        if (!pixels) {
            CMJSON(@{@"ok": @NO, @"code": @"cmio", @"error": @"cannot read picture bytes"});
            return;
        }
        uint32_t head[3] = {htonl((uint32_t)CGImageGetWidth(image)), htonl((uint32_t)CGImageGetHeight(image)),
                            htonl((uint32_t)CGImageGetBytesPerRow(image))};
        NSMutableData *payload = [NSMutableData dataWithBytes:head length:sizeof head];
        [payload appendData:(__bridge NSData *)pixels];
        CFRelease(pixels);
        CMWrite('B', payload);
        return;
    }
    BOOL png = [format isEqual:@"png"];
    NSMutableData *encoded = [NSMutableData data];
    CGImageDestinationRef out = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)encoded,
                                                                 png ? CFSTR("public.png") : CFSTR("public.jpeg"), 1, NULL);
    if (!out) {
        CMJSON(@{@"ok": @NO, @"code": @"cmio", @"error": @"cannot create image encoder"});
        return;
    }
    NSDictionary *options = png ? @{} : @{(__bridge NSString *)kCGImageDestinationLossyCompressionQuality: @0.8};
    CGImageDestinationAddImage(out, image, (__bridge CFDictionaryRef)options);
    BOOL finalized = CGImageDestinationFinalize(out);
    CFRelease(out);
    if (!finalized) {
        CMJSON(@{@"ok": @NO, @"code": @"cmio", @"error": @"cannot encode picture"});
        return;
    }
    CMWrite(png ? 'P' : 'K', encoded);
}

static AVCaptureSession *CMSession;

static void CMStop(void)
{
    [CMSession stopRunning];
    exit(0);
}

static void CMCapture(NSString *wanted, NSString *format, double scale)
{
    if (![@[@"png", @"jpeg", @"bgra"] containsObject:format]) CMFail(@"usage", @"the format is png, jpeg or bgra");
    if (!(scale > 0 && scale <= 1)) CMFail(@"usage", @"the scale is above 0 and at most 1");
    CMAskPermission();
    AVCaptureDevice *device = nil;
    for (AVCaptureDevice *d in CMWaitForDevices(5, wanted)) {
        if ([d.uniqueID isEqual:wanted]) device = d;
    }
    if (!device) CMFail(@"no_device", @"no screen capture device has that id");
    NSError *error = nil;
    AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&error];
    if (!input) CMFail(@"cmio", [NSString stringWithFormat:@"cannot open the device: %@", error.localizedDescription]);
    CMSink *sink = [CMSink new];
    AVCaptureVideoDataOutput *output = [AVCaptureVideoDataOutput new];
    output.videoSettings = @{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA)};
    output.alwaysDiscardsLateVideoFrames = YES;
    [output setSampleBufferDelegate:sink queue:dispatch_queue_create("cmio.frames", DISPATCH_QUEUE_SERIAL)];
    CMSession = [AVCaptureSession new];
    if (![CMSession canAddInput:input] || ![CMSession canAddOutput:output]) {
        CMFail(@"cmio", @"the capture session does not take this device");
    }
    [CMSession addInput:input];
    [CMSession addOutput:output];
    signal(SIGTERM, SIG_IGN);
    dispatch_source_t term = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGTERM, 0, dispatch_get_main_queue());
    dispatch_source_set_event_handler(term, ^{ CMStop(); });
    dispatch_resume(term);
    [CMSession startRunning];
    if (![sink waitForFirst:10]) CMFail(@"cmio", @"the device sent no picture within 10 s");
    CVPixelBufferRef first = [sink copyLatest];
    CMJSON(@{@"ok": @YES, @"w": @(CVPixelBufferGetWidth(first)), @"h": @(CVPixelBufferGetHeight(first))});
    CVPixelBufferRelease(first);
    [NSThread detachNewThreadWithBlock:^{
        char *line = NULL;
        size_t capacity = 0;
        while (getline(&line, &capacity, stdin) > 0) {
            @autoreleasepool {
                CVPixelBufferRef picture = [sink copyLatest];
                CGImageRef image = CMImage(picture, scale);
                CVPixelBufferRelease(picture);
                if (!image) {
                    CMJSON(@{@"ok": @NO, @"code": @"cmio", @"error": @"the picture could not be read"});
                    continue;
                }
                CMSend(image, format);
                CGImageRelease(image);
            }
        }
        dispatch_async(dispatch_get_main_queue(), ^{ CMStop(); });
    }];
    dispatch_main();
}

int main(int argc, const char *argv[])
{
    @autoreleasepool {
        if (argc == 3 && strcmp(argv[1], "list") == 0) {
            CMAllowScreenCaptureDevices();
            NSMutableArray *devices = [NSMutableArray array];
            for (AVCaptureDevice *d in CMWaitForDevices(atof(argv[2]) / 1000, nil)) {
                [devices addObject:@{@"id": d.uniqueID ?: @"", @"name": d.localizedName ?: @"", @"model": d.modelID ?: @""}];
            }
            CMJSON(@{@"ok": @YES, @"devices": devices});
            return 0;
        }
        if (argc == 5 && strcmp(argv[1], "capture") == 0) {
            CMAllowScreenCaptureDevices();
            CMCapture(@(argv[2]), @(argv[3]), atof(argv[4]));
        }
        CMFail(@"usage", @"usage: cmio list <wait ms> | capture <id> <png|jpeg|bgra> <scale>");
    }
}
