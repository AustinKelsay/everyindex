#import <EventKit/EventKit.h>
#import <Foundation/Foundation.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

// Diagnostics must never instantiate a store or request permission.
int eidx_apple_calendar_auth_status(void) {
    @autoreleasepool {
        return (int)[EKEventStore authorizationStatusForEntityType:EKEntityTypeEvent];
    }
}

// 0 = complete snapshot, 1 = permission refused, 2 = read/encoding error.
// Never pass NSError or exception details through FFI.
static int fail(char **error, int code, const char *message) {
    if (error) *error = strdup(message);
    return code;
}

static int encode(NSArray *rows, char **out_json, char **out_error) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:rows options:0 error:NULL];
    if (!data || !(*out_json = strndup(data.bytes, data.length))) {
        return fail(out_error, 2, "Cannot encode EventKit snapshot");
    }
    return 0;
}

void eidx_apple_eventkit_free(char *ptr) {
    free(ptr);
}

static NSDictionary *participant(EKParticipant *person) {
    NSURL *url = person.URL;
    NSString *scheme = url.scheme.lowercaseString;
    NSString *handle = nil;
    if ([scheme isEqualToString:@"mailto"] || [scheme isEqualToString:@"tel"]) {
        // mailto: and tel: are opaque URLs. NSURL.path is nil for them.
        NSString *address = [url.resourceSpecifier componentsSeparatedByString:@"?"].firstObject;
        handle = address.stringByRemovingPercentEncoding;
    }
    return @{@"name": person.name ?: @"", @"email": handle ?: @""};
}

static int denied(char **error) {
    return fail(error, 1, "Check System Settings -> Privacy & Security -> Calendars");
}

int eidx_apple_calendar_fetch_json(int64_t start_secs, int64_t end_secs,
                                  char **out_json, char **out_error) {
    if (out_error) *out_error = NULL;
    if (!out_json) return fail(out_error, 2, "Missing Calendar output buffer");
    *out_json = NULL;
    @autoreleasepool {
        // FullAccess and legacy Authorized both have raw value 3. WriteOnly is 4.
        if (eidx_apple_calendar_auth_status() != 3) return denied(out_error);
        if (end_secs <= start_secs) return fail(out_error, 2, "Invalid Calendar interval");
        @try {
            EKEventStore *store = [[EKEventStore alloc] init];
            NSMutableArray *rows = [NSMutableArray array];
            NSMutableSet *seen = [NSMutableSet set];
            // EventKit truncates long predicates. Events overlapping a boundary
            // may appear twice, while a series can share one identifier.
            const int64_t slice = 730LL * 86400;
            for (int64_t cursor = start_secs; cursor < end_secs;) {
                @autoreleasepool {
                    int64_t next = cursor > INT64_MAX - slice ? end_secs : MIN(cursor + slice, end_secs);
                    NSDate *start = [NSDate dateWithTimeIntervalSince1970:cursor];
                    NSDate *end = [NSDate dateWithTimeIntervalSince1970:next];
                    NSPredicate *predicate = [store predicateForEventsWithStartDate:start endDate:end calendars:nil];
                    NSArray<EKEvent *> *events = predicate ? [store eventsMatchingPredicate:predicate] : nil;
                    if (!events) return fail(out_error, 2, "Cannot enumerate Apple Calendar");
                    for (EKEvent *event in events) {
                        if (event.status == EKEventStatusCanceled) continue;
                        NSString *identifier = event.eventIdentifier;
                        if (!identifier.length || !event.startDate || !event.endDate) {
                            return fail(out_error, 2, "Incomplete Apple Calendar event");
                        }
                        // occurrenceDate is the original date even for a moved exception.
                        NSDate *date = nil;
                        if (event.hasRecurrenceRules || event.isDetached) {
                            date = event.occurrenceDate ?: event.startDate;
                        }
                        id occurrence = date ? @((int64_t)date.timeIntervalSince1970) : [NSNull null];
                        NSArray *key = @[identifier, occurrence];
                        if ([seen containsObject:key]) continue;
                        [seen addObject:key];
                        NSMutableArray *guests = [NSMutableArray array];
                        for (EKParticipant *guest in event.attendees) {
                            [guests addObject:participant(guest)];
                        }
                        [rows addObject:@{
                            @"identifier": identifier, @"occurrence": occurrence,
                            @"calendar": event.calendar.title ?: @"", @"title": event.title ?: @"",
                            @"start_secs": @((int64_t)event.startDate.timeIntervalSince1970),
                            @"end_secs": @((int64_t)event.endDate.timeIntervalSince1970),
                            @"all_day": @(event.isAllDay), @"location": event.location ?: @"",
                            @"notes": event.notes ?: @"", @"url": event.URL.absoluteString ?: @"",
                            @"organizer": event.organizer ? participant(event.organizer) : [NSNull null],
                            @"attendees": guests
                        }];
                    }
                    if (eidx_apple_calendar_auth_status() != 3) return denied(out_error);
                    cursor = next;
                }
            }
            return encode(rows, out_json, out_error);
        } @catch (NSException *exception) {
            return fail(out_error, 2, "Cannot read Apple Calendar");
        }
    }
}
