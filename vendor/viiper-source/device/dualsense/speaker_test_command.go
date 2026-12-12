package dualsense

// SetSpeakerTestCallback registers the host-facing speaker test start/stop hook.
func (d *DualSense) SetSpeakerTestCallback(callback func(bool)) {
	d.mtx.Lock()
	defer d.mtx.Unlock()
	d.speakerTestCallback = callback
	d.speakerTestPrepared = false
}

func (d *DualSense) handleSpeakerTestCommand(command []byte) {
	if command[0] != 6 { // audio test device
		return
	}
	d.mtx.Lock()
	defer d.mtx.Unlock()
	switch command[1] {
	case 4: // select the waveform output
		d.speakerTestPrepared = false
		if len(command) >= 22 && command[4] == 8 {
			for i, value := range command[2:] {
				if i != 2 && value != 0 {
					return
				}
			}
			d.speakerTestPrepared = true
		}
	case 2: // start or stop the waveform
		if len(command) < 5 || command[3] != 1 || command[4] != 0 || command[2] > 1 {
			return
		}
		for _, value := range command[5:] {
			if value != 0 {
				return
			}
		}
		start := command[2] == 1
		if d.speakerTestCallback != nil && (!start || d.speakerTestPrepared) {
			d.speakerTestCallback(start)
		}
		d.speakerTestPrepared = false
	}
}
