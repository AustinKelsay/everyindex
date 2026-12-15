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

int eidx_apple_reminders_auth_status(void) {
    @autoreleasepool {
        return (int)[EKEventStore authorizationStatusForEntityType:EKEntityTypeReminder];
    }
}

static int reminders_denied(char **error) {
    return fail(error, 1, "Check System Settings -> Privacy & Security -> Reminders for Full Access");
}

static NSDate *reminder_due(NSDateComponents *components) {
    if (!components) return nil;
    NSDateComponents *date = [components copy];
    // Like portable DATE values, preserve an all-day reminder's written UTC day.
    if (date.hour == NSDateComponentUndefined && date.minute == NSDateComponentUndefined &&
        date.second == NSDateComponentUndefined) {
        date.timeZone = [NSTimeZone timeZoneForSecondsFromGMT:0];
    }
    NSCalendar *calendar = [[NSCalendar alloc] initWithCalendarIdentifier:NSCalendarIdentifierGregorian];
    calendar.timeZone = date.timeZone ?: [NSTimeZone localTimeZone];
    return [calendar dateFromComponents:date];
}

// Store and token belong to the request queue. Publish the result only after
// submission returns, even if EventKit calls the completion synchronously.
@interface EidxReminderRequest : NSObject
@property(nonatomic, strong) EKEventStore *store;
@property(nonatomic, strong) id token;
@property(nonatomic, strong) NSArray<EKReminder *> *result;
@end
@implementation EidxReminderRequest
@end

int eidx_apple_reminders_fetch_json(char **out_json, char **out_error) {
    if (out_error) *out_error = NULL;
    if (!out_json) return fail(out_error, 2, "Missing Reminders output buffer");
    *out_json = NULL;
    @autoreleasepool {
        if (eidx_apple_reminders_auth_status() != 3) return reminders_denied(out_error);
        @try {
            // Keep store creation, submission and cancellation off the Sync thread.
            // The serial queue orders cancellation behind token assignment even if
            // fetchRemindersMatchingPredicate: itself stalls before returning.
            dispatch_queue_t queue = dispatch_queue_create("eidx.reminders", DISPATCH_QUEUE_SERIAL);
            dispatch_semaphore_t ready = dispatch_semaphore_create(0);
            __attribute__((objc_precise_lifetime)) EidxReminderRequest *request = [EidxReminderRequest new];
            __weak EidxReminderRequest *weakRequest = request;
            dispatch_async(queue, ^{
                @autoreleasepool {
                    @try {
                        request.store = [[EKEventStore alloc] init];
                        NSPredicate *predicate = [request.store predicateForRemindersInCalendars:nil];
                        if (predicate) {
                            // Retain only the queue and semaphore. A late completion
                            // cannot retain the store or access any FFI output slots.
                            request.token = [request.store fetchRemindersMatchingPredicate:predicate
                                completion:^(NSArray<EKReminder *> *rows) {
                                    dispatch_async(queue, ^{
                                        EidxReminderRequest *pending = weakRequest;
                                        // Only a successful submission can publish, once.
                                        if (!pending.token) return;
                                        pending.token = nil;
                                        pending.result = rows;
                                        dispatch_semaphore_signal(ready);
                                    });
                                }];
                            if (request.token) return;
                        }
                    } @catch (NSException *exception) {
                        // Publish only a failed snapshot.
                    }
                    dispatch_semaphore_signal(ready);
                }
            });
            if (dispatch_semaphore_wait(ready, dispatch_time(DISPATCH_TIME_NOW, 15 * NSEC_PER_SEC))) {
                dispatch_async(queue, ^{
                    @autoreleasepool {
                        @try {
                            id token = request.token;
                            request.token = nil;
                            if (token) [request.store cancelFetchRequest:token];
                        } @catch (NSException *exception) {
                            // Cancellation is best effort after a timeout.
                        }
                    }
                });
                return fail(out_error, 2, "Apple Reminders fetch timed out");
            }
            if (eidx_apple_reminders_auth_status() != 3) return reminders_denied(out_error);
            NSArray<EKReminder *> *result = request.result;
            if (!result) return fail(out_error, 2, "Cannot enumerate Apple Reminders");

            NSMutableArray *rows = [NSMutableArray arrayWithCapacity:result.count];
            for (EKReminder *item in result) {
                @autoreleasepool {
                    NSString *identifier = item.calendarItemIdentifier;
                    NSDateComponents *components = item.dueDateComponents;
                    NSDate *due = reminder_due(components);
                    NSDate *completion = item.completionDate;
                    if (!identifier.length || (components && !due) || item.priority > 9) {
                        return fail(out_error, 2, "Incomplete Apple Reminders item");
                    }
                    [rows addObject:@{
                        @"identifier": identifier, @"list": item.calendar.title ?: @"",
                        @"title": item.title ?: @"", @"completed": @(item.isCompleted),
                        @"due_secs": due ? @((int64_t)due.timeIntervalSince1970) : [NSNull null],
                        @"completion_secs": completion ? @((int64_t)completion.timeIntervalSince1970) : [NSNull null],
                        @"priority": @(item.priority), @"notes": item.notes ?: @"",
                        @"url": item.URL.absoluteString ?: @""
                    }];
                }
            }
            if (eidx_apple_reminders_auth_status() != 3) return reminders_denied(out_error);
            return encode(rows, out_json, out_error);
        } @catch (NSException *exception) {
            return fail(out_error, 2, "Cannot read Apple Reminders");
        }
    }
}
