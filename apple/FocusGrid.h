#import <UIKit/UIKit.h>

/// Turns tvOS's focus moves into steps for a page that keeps its own focus: tvOS moves focus through an invisible grid
/// of poster-sized cells over the page as it would through an app's posters. Focus goes back to the middle once the
/// remote rests.
@interface FocusGrid : UICollectionView
@property(nonatomic, copy) void (^onStep)(UIFocusHeading heading);
/// tvOS's fast scrolling has come to a stop, though its bar would keep focus for a couple of seconds more: the owner
/// puts a new grid in this one's place, which ends it.
@property(nonatomic, copy) void (^onStopped)(void);
- (instancetype)initWithFrame:(CGRect)frame;
@end
