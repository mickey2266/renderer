#import <UIKit/UIKit.h>

/// Turns tvOS's focus moves into steps for a page that keeps its own focus: tvOS moves focus through an invisible grid
/// of poster-sized cells over the page as it would through an app's posters. Focus goes back to the middle once the
/// remote rests.
@interface FocusGrid : UICollectionView
@property(nonatomic, copy) void (^onStep)(UIFocusHeading heading);
/// tvOS's fast scrolling moved focus off the cells, to an index of its own that it keeps until the remote rests: the
/// owner puts a new grid in this one's place, which ends it.
@property(nonatomic, copy) void (^onTaken)(void);
- (instancetype)initWithFrame:(CGRect)frame;
@end
