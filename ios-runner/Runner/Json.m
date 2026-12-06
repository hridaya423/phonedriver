#import "Json.h"

NSErrorDomain const PURunnerErrorDomain = @"dev.phonedriver.runner";

NSError *PUError(PURunnerError code, NSString *message)
{
    return [NSError errorWithDomain:PURunnerErrorDomain
                               code:code
                           userInfo:@{NSLocalizedDescriptionKey: message}];
}

NSString *PUErrorCodeName(NSError *error)
{
    if (![error.domain isEqualToString:PURunnerErrorDomain]) {
        return @"failed";
    }
    switch ((PURunnerError)error.code) {
    case PURunnerErrorBadRequest: return @"bad_request";
    case PURunnerErrorUnsupported: return @"unsupported";
    case PURunnerErrorFailed: return @"failed";
    }
    return @"failed";
}

// A lone half of a surrogate pair becomes U+FFFD, one UTF-16 unit for one, so a value iOS cut stays its length.
static NSString *PUPaired(NSString *s)
{
    NSMutableString *paired = nil;
    for (NSUInteger i = 0; i < s.length; i++) {
        unichar c = [s characterAtIndex:i];
        if (CFStringIsSurrogateHighCharacter(c) && i + 1 < s.length
            && CFStringIsSurrogateLowCharacter([s characterAtIndex:i + 1])) {
            i++;
        } else if (CFStringIsSurrogateHighCharacter(c) || CFStringIsSurrogateLowCharacter(c)) {
            if (!paired) paired = [s mutableCopy];
            [paired replaceCharactersInRange:NSMakeRange(i, 1) withString:@"\uFFFD"];
        }
    }
    return paired ?: s;
}

static id PUCleaned(id value)
{
    if ([value isKindOfClass:NSString.class]) return PUPaired(value);
    if ([value isKindOfClass:NSNumber.class]) {
        NSNumber *number = value;
        return CFNumberIsFloatType((CFNumberRef)number) && !isfinite(number.doubleValue) ? @0 : value;
    }
    if ([value isKindOfClass:NSArray.class]) {
        NSMutableArray *items = [NSMutableArray array];
        for (id item in value) [items addObject:PUCleaned(item)];
        return items;
    }
    if ([value isKindOfClass:NSDictionary.class]) {
        NSMutableDictionary *fields = [NSMutableDictionary dictionary];
        for (id key in value) fields[key] = PUCleaned(value[key]);
        return fields;
    }
    return value;
}

NSData *PUJSON(NSDictionary *message)
{
    NSData *json = nil;
    // iOS cuts an accessibility value at 512 UTF-16 units, also between the halves of an emoji. NSJSONSerialization
    // then writes nothing at all (Foundation error 3852, macOS 27), and the host read an empty frame. A frame that
    // is NaN or infinite (a CGRectNull) makes it throw.
    @try {
        json = [NSJSONSerialization dataWithJSONObject:message options:0 error:nil];
    } @catch (NSException *e) {
    }
    if (json) return json;
    @try {
        json = [NSJSONSerialization dataWithJSONObject:PUCleaned(message) options:0 error:nil];
    } @catch (NSException *e) {
    }
    return json;
}

NSData *PUFrame(NSDictionary *message)
{
    NSData *json = PUJSON(message);
    uint32_t length = CFSwapInt32HostToBig((uint32_t)json.length);
    NSMutableData *frame = [NSMutableData dataWithBytes:&length length:sizeof length];
    [frame appendData:json];
    return frame;
}

NSDictionary *PUParse(NSData *body, NSError **error)
{
    id object = [NSJSONSerialization JSONObjectWithData:body options:0 error:nil];
    if (![object isKindOfClass:NSDictionary.class]) {
        if (error) *error = PUError(PURunnerErrorBadRequest, @"frame is not a JSON object");
        return nil;
    }
    return object;
}

NSNumber *PUPoint(CGFloat value)
{
    long long hundredths = llround(value * 100);
    return [NSDecimalNumber decimalNumberWithMantissa:(unsigned long long)llabs(hundredths)
                                             exponent:-2
                                           isNegative:hundredths < 0];
}
