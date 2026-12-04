#import <Foundation/Foundation.h>
#import <Vision/Vision.h>
#include <stdlib.h>
#include <string.h>

static char *oe_strdup_nsstring(NSString *str) {
    if (str == nil) {
        return strdup("");
    }
    const char *utf8 = [str UTF8String];
    if (utf8 == NULL) {
        return strdup("");
    }
    return strdup(utf8);
}

int oe_vision_ocr_file(const char *path, char **out_text, char **out_error) {
    if (out_text != NULL) {
        *out_text = NULL;
    }
    if (out_error != NULL) {
        *out_error = NULL;
    }
    if (path == NULL || out_text == NULL) {
        if (out_error != NULL) {
            *out_error = strdup("invalid null argument to oe_vision_ocr_file");
        }
        return 1;
    }

    @autoreleasepool {
        NSString *nsPath = [NSString stringWithUTF8String:path];
        if (nsPath == nil) {
            if (out_error != NULL) {
                *out_error = strdup("path is not valid UTF-8");
            }
            return 2;
        }

        if (![[NSFileManager defaultManager] fileExistsAtPath:nsPath]) {
            if (out_error != NULL) {
                *out_error = oe_strdup_nsstring(
                    [NSString stringWithFormat:@"image file does not exist: %@", nsPath]
                );
            }
            return 3;
        }

        NSURL *url = [NSURL fileURLWithPath:nsPath];
        VNRecognizeTextRequest *request = [[VNRecognizeTextRequest alloc] init];
        request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
        request.usesLanguageCorrection = YES;

        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithURL:url options:@{}];
        NSError *error = nil;
        BOOL ok = [handler performRequests:@[request] error:&error];
        if (!ok) {
            if (out_error != NULL) {
                NSString *msg = error != nil
                    ? [error localizedDescription]
                    : @"Vision text recognition failed";
                *out_error = oe_strdup_nsstring(msg);
            }
            return 4;
        }

        NSMutableArray<NSString *> *lines = [NSMutableArray array];
        for (VNRecognizedTextObservation *observation in request.results) {
            VNRecognizedText *candidate = [[observation topCandidates:1] firstObject];
            if (candidate != nil && candidate.string.length > 0) {
                [lines addObject:candidate.string];
            }
        }

        NSString *joined = [lines componentsJoinedByString:@"\n"];
        *out_text = oe_strdup_nsstring(joined);
        return 0;
    }
}

void oe_vision_free(char *ptr) {
    free(ptr);
}
