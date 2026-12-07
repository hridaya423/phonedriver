#define main simio_main
#import "../SimIO/simio.m"
#undef main

int main(int argc, char **argv)
{
    @autoreleasepool {
        NSString *which = argc > 1 ? @(argv[1]) : @"";
        if ([which isEqualToString:@"answers"] || [which isEqualToString:@"left"]) {
            char *line = NULL;
            size_t capacity = 0;
            while (getline(&line, &capacity, stdin) > 0) {
                @autoreleasepool {
                    PUReply(PUAnswer(line, capacity));
                }
                if ([which isEqualToString:@"left"]) {
                    size_t left = 0;
                    for (size_t i = 0; i < capacity; i++) left += line[i] != 0;
                    fprintf(stderr, "left %zu\n", left);
                }
            }
            return 0;
        }
        unichar half = 0xD83D;
        NSString *cut = [[@"" stringByPaddingToLength:511 withString:@"a" startingAtIndex:0]
            stringByAppendingString:[NSString stringWithCharacters:&half length:1]];
        NSDictionary *reply = nil;
        if ([which isEqualToString:@"null_rect"]) {
            CGRect f = CGRectNull;
            reply = @{@"id": @3, @"ok": @YES, @"nodes": @[@{@"b": @[@(f.origin.x), @(f.origin.y), @(f.size.width), @(f.size.height)]}]};
        } else if ([which isEqualToString:@"nan"]) {
            reply = @{@"id": @3, @"ok": @YES, @"nodes": @[@{@"a": @[@(NAN), @(-INFINITY)]}]};
        } else if ([which isEqualToString:@"surrogate"]) {
            reply = @{@"id": @3, @"ok": @YES, @"nodes": @[@{@"v": cut, @"l": @"whole \U0001F600"}]};
        }
        PUReply(reply);
    }
    return 0;
}
