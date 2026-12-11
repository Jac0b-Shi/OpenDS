package usb

import (
	"context"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

// The first reservation must be served immediately (no artificial delay when
// the stream is idle) and anchor the following frame slots.
func TestIsocPacerIdleStartsImmediately(t *testing.T) {
	p := isocPacer{interval: time.Millisecond}
	start := time.Now()
	require.True(t, p.wait(context.Background(), 4))
	assert.Less(t, time.Since(start), 50*time.Millisecond, "idle URB must not be delayed")
}

// Consecutive reservations are spaced one USB frame per packet: a burst of
// one-packet URBs takes one millisecond each, so the host cannot consume
// audio faster than realtime.
func TestIsocPacerSerializesFrames(t *testing.T) {
	p := isocPacer{interval: time.Millisecond}
	require.True(t, p.wait(context.Background(), 1)) // anchor, immediate

	start := time.Now()
	for i := 0; i < 5; i++ {
		require.True(t, p.wait(context.Background(), 1))
	}
	elapsed := time.Since(start)
	assert.GreaterOrEqual(t, elapsed, 4*time.Millisecond, "5 frames must take ~5ms")
	assert.Less(t, elapsed, time.Second, "pacing must not run away")
}

// A URB's duration scales with its packet count (one frame per packet).
func TestIsocPacerScalesWithPacketCount(t *testing.T) {
	p := isocPacer{interval: time.Millisecond}
	require.True(t, p.wait(context.Background(), 8)) // anchor

	start := time.Now()
	require.True(t, p.wait(context.Background(), 8))
	assert.GreaterOrEqual(t, time.Since(start), 7*time.Millisecond, "8 packets occupy 8 frames")
}

// After an idle gap the credit is clamped: a burst following a pause is
// served immediately rather than replaying the missed frames.
func TestIsocPacerClampsAfterIdle(t *testing.T) {
	p := isocPacer{interval: time.Millisecond}
	require.True(t, p.wait(context.Background(), 1))

	time.Sleep(20 * time.Millisecond)
	start := time.Now()
	require.True(t, p.wait(context.Background(), 1))
	assert.Less(t, time.Since(start), 5*time.Millisecond, "idle gap must not accrue a backlog")
}

// Cancellation (UNLINK / device removal) must release a waiting URB.
func TestIsocPacerCancelsOnContext(t *testing.T) {
	p := isocPacer{interval: time.Millisecond}
	require.True(t, p.wait(context.Background(), 1)) // anchor one frame ahead

	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		time.Sleep(10 * time.Millisecond)
		cancel()
	}()
	start := time.Now()
	assert.False(t, p.wait(ctx, 100), "cancelled wait must report false")
	assert.Less(t, time.Since(start), 500*time.Millisecond, "cancellation must release promptly")
}

// Synchronous slot reservation must assign contiguous [start, due) windows in
// submission order: the first idle URB starts immediately while pipelined URBs
// deliver at the start of their reserved slot and complete at its end.
func TestIsocPacerReserveSerializesSlots(t *testing.T) {
	p := isocPacer{interval: time.Millisecond}
	base := time.Now()
	s1, d1 := p.reserveWindowAt(base, 10)
	s2, d2 := p.reserveWindowAt(base, 10)
	assert.Equal(t, base, s1, "first idle slot must start immediately")
	assert.Equal(t, 10*time.Millisecond, d1.Sub(s1), "first slot must reserve 10 frames from start")
	assert.Equal(t, d1, s2, "second pipelined slot must start when first slot completes")
	assert.Equal(t, 10*time.Millisecond, d2.Sub(s2), "second slot must advance by 10 frames")
	require.True(t, waitUntil(context.Background(), d1))
	require.True(t, waitUntil(context.Background(), d2))
	assert.GreaterOrEqual(t, time.Since(base), 18*time.Millisecond, "20 reserved frames must still pace completions")
}

// Two late OUT URBs arriving after the previous slot already elapsed must
// re-anchor the first to now and space the second by a full slot duration so
// back-to-back late arrivals cannot burst into the feeder queue.
func TestIsocPacerReserveWindowPreventsLateBurst(t *testing.T) {
	p := isocPacer{interval: time.Millisecond}
	base := time.Now()
	_, d1 := p.reserveWindowAt(base, 10)
	late := d1.Add(9900 * time.Microsecond)
	s2, d2 := p.reserveWindowAt(late, 10)
	s3, d3 := p.reserveWindowAt(late, 10)
	assert.Equal(t, late, s2, "first late URB should anchor at arrival time")
	assert.Equal(t, 10*time.Millisecond, s3.Sub(s2), "second late URB must be spaced by a full 10ms slot")
	assert.Equal(t, 10*time.Millisecond, d2.Sub(s2))
	assert.Equal(t, 10*time.Millisecond, d3.Sub(s3))
}

func TestIsocPacerUsesEndpointServiceInterval(t *testing.T) {
	base := time.Now()
	p := isocPacer{interval: 125 * time.Microsecond}
	start, due := p.reserveWindowAt(base, 10)
	assert.Equal(t, base, start)
	assert.Equal(t, 1250*time.Microsecond, due.Sub(start))
	assert.Equal(t, due.Add(125*time.Microsecond), p.reserveAt(base, 1))
}
