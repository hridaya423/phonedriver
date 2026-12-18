#define main simio_main
#import "../SimIO/simio.m"
#undef main

int main(void)
{
    @autoreleasepool {
        char *line = NULL;
        size_t capacity = 0;
        while (getline(&line, &capacity, stdin) > 0) {
            @autoreleasepool {
                PUReply(PUAnswer(line, capacity));
            }
            size_t left = 0;
            for (size_t i = 0; i < capacity; i++) left += line[i] != 0;
            fprintf(stderr, "left %zu\n", left);
        }
    }
    return 0;
}
