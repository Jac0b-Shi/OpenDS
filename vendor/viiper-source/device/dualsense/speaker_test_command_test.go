package dualsense

import (
	"testing"

	"github.com/stretchr/testify/require"
)

func TestUSBFeatureSpeakerTestCommand(t *testing.T) {
	for _, edge := range []bool{false, true} {
		d, err := new(nil, edge)
		require.NoError(t, err)
		var calls []bool
		d.SetSpeakerTestCallback(func(active bool) { calls = append(calls, active) })
		send := func(command ...byte) {
			report := make([]byte, 64)
			report[0] = featureIDCommand
			copy(report[1:], command)
			_, handled := d.HandleControl(hidClassOUT, hidSetReport, 0x0380, 3, 64, report)
			require.True(t, handled)
		}
		send(6, 2, 1, 1, 0)
		send(6, 4, 0, 0, 0, 0, 4, 0, 6)
		send(6, 2, 1, 1, 0)
		require.Empty(t, calls, "bare start and headphone setup do not start the speaker")
		send(6, 4, 0, 0, 8)
		send(6, 2, 1, 1, 0)
		send(6, 2, 1, 1, 0)
		send(6, 2, 0, 1, 0)
		require.Equal(t, []bool{true, false}, calls)
	}
}
