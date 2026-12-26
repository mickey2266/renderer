#import "TimedLayer.h"

#import <Metal/Metal.h>
#import <os/lock.h>

enum { kMost = 16 };

/// A frame from its first drawing on: set before it's swapped and read once it has shown.
@interface TimedFrame : NSObject {
 @public
  uint64_t _number;
  CFTimeInterval _handed;
}
@end

@implementation TimedFrame
@end

@implementation TimedLayer {
  // On the thread that draws.
  uint64_t _count;
  TimedFrame *_drawn;
  os_unfair_lock _lock;
  // Under the lock, the oldest first, with the number of its swap for `ago`.
  RendererShown _shown[kMost];
  int _shownCount;
}

- (id<CAMetalDrawable>)nextDrawable {
  id<CAMetalDrawable> drawable = [super nextDrawable];
  _drawn = nil;
  // The simulator doesn't tell when a drawable showed.
#if !TARGET_OS_SIMULATOR
  if (!drawable) return nil;
  TimedFrame *frame = _drawn = [TimedFrame new];
  __weak TimedLayer *weakSelf = self;
  [drawable addPresentedHandler:^(id<MTLDrawable> shown) {
    // 0 for one that never did.
    if (shown.presentedTime > 0 && frame->_number) [weakSelf showed:frame->_number after:shown.presentedTime - frame->_handed];
  }];
#endif
  return drawable;
}

- (void)handOver {
  _count++;
  if (!_drawn) return;
  _drawn->_number = _count;
  _drawn->_handed = CACurrentMediaTime();
  _drawn = nil;
}

- (void)showed:(uint64_t)number after:(CFTimeInterval)after {
  os_unfair_lock_lock(&_lock);
  // Nobody asked for a while: the oldest goes.
  if (_shownCount == kMost) memmove(_shown, _shown + 1, --_shownCount * sizeof *_shown);
  _shown[_shownCount++] = (RendererShown){number, after};
  os_unfair_lock_unlock(&_lock);
}

- (int)takeShown:(RendererShown *)frames most:(int)most {
  os_unfair_lock_lock(&_lock);
  int count = MIN(most, _shownCount);
  for (int i = 0; i < count; i++) frames[i] = (RendererShown){_count - _shown[i].ago, _shown[i].after};
  memmove(_shown, _shown + count, (_shownCount -= count) * sizeof *_shown);
  os_unfair_lock_unlock(&_lock);
  return count;
}

@end
