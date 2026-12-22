#import "FocusGrid.h"

static const NSInteger kRows = 200, kAcross = 200;
/// Fast scrolling that moves the grid no row in this long is over, or never moved it.
static const NSTimeInterval kStill = 0.4;
/// The page's steps come no closer than this while tvOS scrolls fast. What goes by in between is left out, or the page
/// would go on once the remote had stopped.
static const NSTimeInterval kSoonest = 0.05;
static const CGFloat kWidth = 250, kHeight = 375, kGapAcross = 40, kGapDown = 100;

@interface PosterLayout : UICollectionViewLayout
@end

@implementation PosterLayout

// UIKit's cache of the cells otherwise throws in some focus searches.
- (BOOL)shouldInvalidateLayoutForBoundsChange:(CGRect)bounds {
  return YES;
}

- (CGSize)collectionViewContentSize {
  return CGSizeMake(kAcross * (kWidth + kGapAcross), kRows * (kHeight + kGapDown));
}

- (UICollectionViewLayoutAttributes *)layoutAttributesForItemAtIndexPath:(NSIndexPath *)path {
  UICollectionViewLayoutAttributes *cell = [UICollectionViewLayoutAttributes layoutAttributesForCellWithIndexPath:path];
  NSInteger row = path.item / kAcross, column = path.item % kAcross;
  cell.frame = CGRectMake(column * (kWidth + kGapAcross), row * (kHeight + kGapDown), kWidth, kHeight);
  return cell;
}

- (NSArray<UICollectionViewLayoutAttributes *> *)layoutAttributesForElementsInRect:(CGRect)rect {
  NSInteger left = MAX(0, (NSInteger)floor(CGRectGetMinX(rect) / (kWidth + kGapAcross)));
  NSInteger right = MIN(kAcross - 1, (NSInteger)floor(CGRectGetMaxX(rect) / (kWidth + kGapAcross)));
  NSInteger top = MAX(0, (NSInteger)floor(CGRectGetMinY(rect) / (kHeight + kGapDown)));
  NSInteger bottom = MIN(kRows - 1, (NSInteger)floor(CGRectGetMaxY(rect) / (kHeight + kGapDown)));
  NSMutableArray *cells = [NSMutableArray array];
  for (NSInteger row = top; row <= bottom; row++)
    for (NSInteger column = left; column <= right; column++)
      [cells addObject:[self layoutAttributesForItemAtIndexPath:[NSIndexPath indexPathForItem:row * kAcross + column inSection:0]]];
  return cells;
}

@end

@interface FocusGrid () <UICollectionViewDataSource, UICollectionViewDelegate>
@end

@implementation FocusGrid {
  NSIndexPath *_at;
  NSTimer *_rest;
  /// While tvOS's fast scrolling has focus: the row and column last passed, when the page last took a step, and a timer
  /// for when the grid is still.
  BOOL _isFast;
  NSInteger _passedRow, _passedColumn;
  NSTimeInterval _stepped;
  NSTimer *_still;
}

static NSIndexPath *middle(void) {
  return [NSIndexPath indexPathForItem:(kRows / 2) * kAcross + kAcross / 2 inSection:0];
}

- (instancetype)initWithFrame:(CGRect)frame {
  if (!(self = [super initWithFrame:frame collectionViewLayout:[PosterLayout new]])) return nil;
  self.backgroundColor = UIColor.clearColor;
  self.remembersLastFocusedIndexPath = NO;
#if TARGET_OS_TV
  // Its index is over the page, on the right, during fast scrolling.
  self.indexDisplayMode = UIScrollViewIndexDisplayModeAlwaysHidden;
#endif
  self.dataSource = self;
  self.delegate = self;
  [self registerClass:UICollectionViewCell.class forCellWithReuseIdentifier:@"cell"];
  return self;
}

- (void)didMoveToWindow {
  [super didMoveToWindow];
  if (!self.window) return;
  [self layoutIfNeeded];
  [self scrollToMiddle];
}

- (void)scrollToMiddle {
  [self scrollToItemAtIndexPath:middle()
               atScrollPosition:UICollectionViewScrollPositionCenteredVertically | UICollectionViewScrollPositionCenteredHorizontally
                       animated:NO];
}

// A move the app makes has no heading, so the page hears nothing of it.
- (void)rested {
  NSInteger row = _at.item / kAcross, column = _at.item % kAcross;
  if (!_at || (labs(row - kRows / 2) < 20 && labs(column - kAcross / 2) < 20)) return;
  [self recentre];
}

- (void)recentre {
  // Asked for just before tvOS's fast scrolling began, which it would end.
  if (_isFast) return;
  [self scrollToMiddle];
  [self setNeedsFocusUpdate];
  [self updateFocusIfNeeded];
}

/*
 * Quick swipes down a long scroll view turn on tvOS's fast scrolling, which moves focus to an index of its own inside
 * it, hidden or not (`indexDisplayMode` only hides it), and scrolls the view itself. No cell has focus there, so the
 * page heard nothing and stood still until tvOS let go, a couple of seconds after the remote rests. The rows that go
 * by are the page's steps instead, and once none do the owner replaces the grid, which ends it. Focus on anything of
 * the grid's that isn't a cell is that index.
 */
- (void)didUpdateFocusInContext:(UIFocusUpdateContext *)context withAnimationCoordinator:(UIFocusAnimationCoordinator *)coordinator {
  [super didUpdateFocusInContext:context withAnimationCoordinator:coordinator];
  UIView *next = context.nextFocusedView;
  BOOL isIndex = next && next != self && [next isDescendantOfView:self] && ![next isKindOfClass:UICollectionViewCell.class];
  if (isIndex == _isFast) return;
  _isFast = isIndex;
  [_still invalidate];
  if (!isIndex) return;
  NSLog(@"[renderer] tvOS's fast scrolling took focus (%@)", NSStringFromClass(next.class));
  [_rest invalidate];
  _passedRow = self.middleRow;
  _passedColumn = self.middleColumn;
  [self waitForStill];
}

- (void)waitForStill {
  [_still invalidate];
  __weak FocusGrid *weakSelf = self;
  _still = [NSTimer timerWithTimeInterval:kStill repeats:NO block:^(NSTimer *t) {
    FocusGrid *grid = weakSelf;
    if (grid && grid->_isFast && grid.onTaken) grid.onTaken();
  }];
  // Also while tvOS tracks a scroll.
  [NSRunLoop.mainRunLoop addTimer:_still forMode:NSRunLoopCommonModes];
}

/// The row and column at the middle of the screen.
- (NSInteger)middleRow {
  return (NSInteger)floor(CGRectGetMidY(self.bounds) / (kHeight + kGapDown));
}

- (NSInteger)middleColumn {
  return (NSInteger)floor(CGRectGetMidX(self.bounds) / (kWidth + kGapAcross));
}

- (void)scrollViewDidScroll:(UIScrollView *)view {
  if (!_isFast) return;
  NSInteger down = self.middleRow - _passedRow, across = self.middleColumn - _passedColumn;
  if (!down && !across) return;
  _passedRow += down;
  _passedColumn += across;
  [self waitForStill];
  NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
  if (now - _stepped < kSoonest) return;
  _stepped = now;
  self.onStep(labs(down) >= labs(across) ? (down > 0 ? UIFocusHeadingDown : UIFocusHeadingUp)
                                         : (across > 0 ? UIFocusHeadingRight : UIFocusHeadingLeft));
}

- (NSInteger)collectionView:(UICollectionView *)view numberOfItemsInSection:(NSInteger)section {
  return kRows * kAcross;
}

- (UICollectionViewCell *)collectionView:(UICollectionView *)view cellForItemAtIndexPath:(NSIndexPath *)path {
  return [view dequeueReusableCellWithReuseIdentifier:@"cell" forIndexPath:path];
}

- (NSIndexPath *)indexPathForPreferredFocusedViewInCollectionView:(UICollectionView *)view {
  return middle();
}

- (void)collectionView:(UICollectionView *)view didUpdateFocusInContext:(UICollectionViewFocusUpdateContext *)context
    withAnimationCoordinator:(UIFocusAnimationCoordinator *)coordinator {
  if (!context.nextFocusedIndexPath) return;
  _at = context.nextFocusedIndexPath;
  // Back from the index, onto whichever cell is there, is no step.
  UIView *was = context.previouslyFocusedView;
  BOOL isBack = was && [was isDescendantOfView:self] && ![was isKindOfClass:UICollectionViewCell.class];
  if (context.focusHeading && !isBack) self.onStep(context.focusHeading);
  [_rest invalidate];
  __weak FocusGrid *weakSelf = self;
  /*
   * Past halfway to an edge, back to the middle at once: swipes move focus several cells at a time, and waiting for the
   * remote to rest let a quick scroll reach the edge, where Down went nowhere.
   */
  NSInteger row = _at.item / kAcross, column = _at.item % kAcross;
  if (labs(row - kRows / 2) > kRows / 4 || labs(column - kAcross / 2) > kAcross / 4) {
    dispatch_async(dispatch_get_main_queue(), ^{
      [weakSelf recentre];
    });
  }
  _rest = [NSTimer scheduledTimerWithTimeInterval:1.5 repeats:NO block:^(NSTimer *t) {
    [weakSelf rested];
  }];
}

@end
