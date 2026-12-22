#import "FocusGrid.h"

static const NSInteger kRows = 200, kAcross = 200;
/// While tvOS scrolls fast, the page takes a step this often until it has caught up, and never trails by more rows than
/// this, or it would go on long after the remote had stopped.
static const NSTimeInterval kStepEvery = 0.04;
static const NSInteger kMostBehind = 8;
/// Fast scrolling is over once the grid has been still for this long, which leaves time for the next swipe.
static const NSTimeInterval kStill = 0.6;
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
  /// While tvOS scrolls fast: the row and column the page has been taken to, and the timer that takes it on.
  NSInteger _toldRow, _toldColumn;
  NSTimer *_follow;
  /// Where the grid was last seen then, and since when it has been there.
  CGPoint _seen;
  NSTimeInterval _seenSince;
  /// The remote's buttons held down.
  NSInteger _held;
}

static NSIndexPath *middle(void) {
  return [NSIndexPath indexPathForItem:(kRows / 2) * kAcross + kAcross / 2 inSection:0];
}

- (instancetype)initWithFrame:(CGRect)frame {
  if (!(self = [super initWithFrame:frame collectionViewLayout:[PosterLayout new]])) return nil;
  self.backgroundColor = UIColor.clearColor;
  // Nothing of the grid is drawn, as an empty mask lets nothing through. tvOS's fast-scroll bar would show how long the
  // grid is, not the page. Hidden by `indexDisplayMode` it isn't the same to tvOS, while this it doesn't notice.
  self.layer.mask = [CALayer layer];
  self.remembersLastFocusedIndexPath = NO;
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
  [self scrollToMiddle];
  [self setNeedsFocusUpdate];
  [self updateFocusIfNeeded];
}

/*
 * Quick swipes down a long scroll view turn on tvOS's fast scrolling: its bar comes up at the right with focus on it,
 * and scrolls the view itself, until the remote has rested for a couple of seconds. No cell has focus meanwhile, so the
 * page heard nothing and stood still while the bar went on. The rows the grid goes past are its steps instead. Focus on
 * anything of the grid's that isn't a cell is that bar.
 */
- (void)didUpdateFocusInContext:(UIFocusUpdateContext *)context withAnimationCoordinator:(UIFocusAnimationCoordinator *)coordinator {
  [super didUpdateFocusInContext:context withAnimationCoordinator:coordinator];
  BOOL isFast = [self isBar:context.nextFocusedView];
  if (isFast == (_follow != nil)) return;
  [_follow invalidate];
  _follow = nil;
  if (!isFast) return;
  // Going back to the middle would take focus from the bar.
  [_rest invalidate];
  _toldRow = self.shownRow;
  _toldColumn = self.shownColumn;
  _seenSince = NSProcessInfo.processInfo.systemUptime;
  __weak FocusGrid *weakSelf = self;
  _follow = [NSTimer timerWithTimeInterval:kStepEvery repeats:YES block:^(NSTimer *t) {
    FocusGrid *grid = weakSelf;
    if (grid.window) [grid follow];
    else [t invalidate];
  }];
  // Also while tvOS tracks a scroll.
  [NSRunLoop.mainRunLoop addTimer:_follow forMode:NSRunLoopCommonModes];
}

- (BOOL)isBar:(UIView *)view {
  return view && view != self && [view isDescendantOfView:self] && ![view isKindOfClass:UICollectionViewCell.class];
}

/// Where the grid is on the screen, partway through a scroll that tvOS animates too.
- (CGRect)shown {
  CALayer *layer = self.layer.presentationLayer;
  return layer ? layer.bounds : self.bounds;
}

- (NSInteger)shownRow {
  return (NSInteger)floor(CGRectGetMidY(self.shown) / (kHeight + kGapDown));
}

- (NSInteger)shownColumn {
  return (NSInteger)floor(CGRectGetMidX(self.shown) / (kWidth + kGapAcross));
}

// A press goes to what has focus until it ends, through the grid. Were the grid gone by then, the page would never hear
// the button come up, and would go on repeating it.
- (void)pressesBegan:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event {
  _held += presses.count;
  [super pressesBegan:presses withEvent:event];
}

- (void)pressesEnded:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event {
  _held -= presses.count;
  [super pressesEnded:presses withEvent:event];
}

- (void)pressesCancelled:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event {
  _held -= presses.count;
  [super pressesCancelled:presses withEvent:event];
}

/// One step of the page towards where the grid is, or the end of it once both have stopped.
- (void)follow {
  CGPoint at = self.shown.origin;
  NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
  if (fabs(at.x - _seen.x) > 1 || fabs(at.y - _seen.y) > 1) {
    _seen = at;
    _seenSince = now;
  }
  NSInteger row = self.shownRow, column = self.shownColumn;
  _toldRow = MAX(row - kMostBehind, MIN(row + kMostBehind, _toldRow));
  _toldColumn = MAX(column - kMostBehind, MIN(column + kMostBehind, _toldColumn));
  NSInteger down = row - _toldRow, across = column - _toldColumn;
  if (!down && !across) {
    if (_held <= 0 && now - _seenSince >= kStill && self.onStopped) self.onStopped();
    return;
  }
  if (labs(down) >= labs(across)) {
    _toldRow += down > 0 ? 1 : -1;
    self.onStep(down > 0 ? UIFocusHeadingDown : UIFocusHeadingUp);
  } else {
    _toldColumn += across > 0 ? 1 : -1;
    self.onStep(across > 0 ? UIFocusHeadingRight : UIFocusHeadingLeft);
  }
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
  // From the bar onto whichever cell is there is no step: the page has followed it.
  if (context.focusHeading && ![self isBar:context.previouslyFocusedView]) self.onStep(context.focusHeading);
  [_rest invalidate];
  __weak FocusGrid *weakSelf = self;
  _rest = [NSTimer scheduledTimerWithTimeInterval:1.5 repeats:NO block:^(NSTimer *t) {
    [weakSelf rested];
  }];
}

@end
