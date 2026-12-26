#import <QuartzCore/QuartzCore.h>
#import "renderer.h"

/// Knows when each frame drawn on it reached the screen, which the system says some time after it did.
@interface TimedLayer : CAMetalLayer
/// The frame drawn is about to be swapped. On the thread that draws, as the next.
- (void)handOver;
/// As `RendererScreen.shown`.
- (int)takeShown:(RendererShown *)frames most:(int)most;
@end
