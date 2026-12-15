// Compile the real bridge against an in-process store. Never instantiate EventKit.
#import <EventKit/EventKit.h>
#import <Foundation/Foundation.h>
#include <assert.h>

static int accessState, stores;
static BOOL revokeAccess, stall, timed, undated, failSubmission;
static dispatch_semaphore_t submitted, resumeSubmission, cancelled;
static NSArray *snapshot;
static void (^late)(NSArray *);

@interface FakeStore : NSObject
@end
@implementation FakeStore
+ (NSInteger)authorizationStatusForEntityType:(EKEntityType)type {
    assert(type == EKEntityTypeReminder);
    return accessState;
}
- (instancetype)init {
    ++stores;
    return [super init];
}
- (NSPredicate *)predicateForRemindersInCalendars:(NSArray *)lists {
    assert(lists == nil);
    return [NSPredicate predicateWithValue:YES];
}
- (id)fetchRemindersMatchingPredicate:(NSPredicate *)predicate completion:(void (^)(NSArray *))done {
    assert(predicate);
    if (revokeAccess) accessState = 2;
    if (stall) {
        late = done;
        dispatch_semaphore_signal(submitted);
        assert(dispatch_semaphore_wait(resumeSubmission, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC)) == 0);
    } else if (failSubmission) {
        done(@[]);
        [NSException raise:@"synthetic" format:@"private details"];
    } else {
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{ done(snapshot); });
    }
    return @1;
}
- (void)cancelFetchRequest:(id)token { assert([token isEqual:@1]); dispatch_semaphore_signal(cancelled); }
@end

// Calendar symbols are compiled but any accidental call would raise.
@interface FakeStore (Unused)
- (NSPredicate *)predicateForEventsWithStartDate:(NSDate *)start endDate:(NSDate *)end calendars:(NSArray *)lists;
- (NSArray *)eventsMatchingPredicate:(NSPredicate *)predicate;
@end

static dispatch_time_t deadline(int64_t delta) {
    if (!stall) return dispatch_time(DISPATCH_TIME_NOW, delta);
    // Deliver a deterministic timeout after the fake store owns the callback.
    assert(dispatch_semaphore_wait(submitted, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC)) == 0);
    return DISPATCH_TIME_NOW;
}
#define EKEventStore FakeStore
#define dispatch_time(when, delta) deadline(delta)
#import "../native/apple_eventkit.m"
#undef dispatch_time
#undef EKEventStore

@interface Task : NSObject
@end
@implementation Task
- (NSString *)calendarItemIdentifier { return @"synthetic"; }
- (NSString *)title { return @"Résumé"; }
- (id)calendar { return self; }
- (BOOL)isCompleted { return YES; }
- (NSDateComponents *)dueDateComponents {
    if (undated) return nil;
    NSDateComponents *date = [NSDateComponents new];
    date.year = 2025; date.month = 1; date.day = 1;
    if (timed) date.hour = 10;
    date.timeZone = [NSTimeZone timeZoneForSecondsFromGMT:3600];
    return date;
}
- (NSDate *)completionDate { return undated ? nil : [NSDate dateWithTimeIntervalSince1970:123]; }
- (NSUInteger)priority { return 5; }
- (NSString *)notes { return @"Notes"; }
- (NSURL *)URL { return [NSURL URLWithString:@"https://example.test"]; }
@end

static NSArray *fetch(int expected, const char *hint) {
    char *json = NULL, *error = NULL;
    int code = eidx_apple_reminders_fetch_json(&json, &error);
    assert(code == expected);
    NSArray *rows = nil;
    if (!code) {
        assert(!error && json);
        rows = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:json length:strlen(json)]
                                                options:0 error:NULL];
        assert(rows);
    } else {
        assert(!json && error && strstr(error, hint) && !strstr(error, "private"));
    }
    eidx_apple_eventkit_free(json);
    eidx_apple_eventkit_free(error);
    return rows;
}

int main(void) {
    @autoreleasepool {
        for (accessState = 0; accessState <= 4; ++accessState) {
            assert(eidx_apple_reminders_auth_status() == accessState);
            if (accessState != 3) fetch(1, "Privacy & Security -> Reminders");
        }
        assert(stores == 0);
        accessState = 3;
        fetch(2, "Reminders"); // nil
        snapshot = @[];
        assert(fetch(0, NULL).count == 0);
        snapshot = @[[Task new]];
        NSDictionary *task = fetch(0, NULL).firstObject;
        NSDictionary *expected = @{@"identifier": @"synthetic", @"list": @"Résumé", @"title": @"Résumé",
            @"completed": @YES, @"priority": @5, @"due_secs": @1735689600, @"completion_secs": @123,
            @"notes": @"Notes", @"url": @"https://example.test"};
        assert([task isEqual:expected]);
        timed = YES;
        assert([fetch(0, NULL).firstObject[@"due_secs"] isEqual:@1735722000]);
        undated = YES;
        NSDictionary *missing = fetch(0, NULL).firstObject;
        assert(missing[@"due_secs"] == [NSNull null] && missing[@"completion_secs"] == [NSNull null]);
        revokeAccess = YES;
        fetch(1, "Privacy & Security -> Reminders");
        revokeAccess = NO;
        accessState = 3;
        failSubmission = YES;
        fetch(2, "Reminders");
        failSubmission = NO;
        stall = YES;
        submitted = dispatch_semaphore_create(0);
        resumeSubmission = dispatch_semaphore_create(0);
        cancelled = dispatch_semaphore_create(0);
        fetch(2, "timed out");
        assert(late);
        late(snapshot); // Deliberately deliver after the FFI stack frame is gone.
        dispatch_semaphore_signal(resumeSubmission);
        assert(dispatch_semaphore_wait(cancelled, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC)) == 0);
        late = nil;
    }
}
