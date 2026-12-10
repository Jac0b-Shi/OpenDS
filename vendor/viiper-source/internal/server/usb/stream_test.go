package usb

import (
	"context"
	"encoding/binary"
	"log/slog"
	"net"
	"testing"
	"time"

	usbdesc "github.com/DualSenseClient/VIIPER/usb"
	"github.com/DualSenseClient/VIIPER/usbip"
	"github.com/DualSenseClient/VIIPER/virtualbus"
	"github.com/stretchr/testify/require"
)

type isocOutTestDevice struct {
	descriptor usbdesc.Descriptor
}

func (d *isocOutTestDevice) GetDeviceSpecificArgs() map[string]any { return nil }

func (d *isocOutTestDevice) GetDescriptor() *usbdesc.Descriptor { return &d.descriptor }

func (d *isocOutTestDevice) HandleTransfer(context.Context, uint32, uint32, []byte) []byte {
	return nil
}

func TestSetInterfaceExitsWhenClientStopsReading(t *testing.T) {
	server := New(ServerConfig{}, slog.Default(), nil)
	bus := virtualbus.New(1)
	t.Cleanup(func() { _ = bus.Close() })
	require.NoError(t, server.AddBus(bus))
	dev := &isocOutTestDevice{descriptor: usbdesc.Descriptor{
		Interfaces: []usbdesc.InterfaceConfig{{
			Descriptor: usbdesc.InterfaceDescriptor{BInterfaceNumber: 1, BAlternateSetting: 1},
			Endpoints: []usbdesc.EndpointDescriptor{
				{BEndpointAddress: 1, BMAttributes: 0x01},
			},
		}},
	}}
	_, err := bus.Add(dev)
	require.NoError(t, err)

	serverConn, client := net.Pipe()
	t.Cleanup(func() { _ = serverConn.Close() })
	t.Cleanup(func() { _ = client.Close() })
	done := make(chan error, 1)
	go func() { done <- server.handleUrbStream(serverConn, dev) }()
	require.NoError(t, client.SetWriteDeadline(time.Now().Add(time.Second)))

	// Queue an isochronous OUT URB, then reset its interface. net.Pipe
	// blocks every reply because this client deliberately never reads.
	iso := make([]byte, urbHdrSize+8+isoDescSize)
	binary.BigEndian.PutUint32(iso, usbip.CmdSubmitCode)
	binary.BigEndian.PutUint32(iso[urbHdrOffsetSeqnum:], 1)
	binary.BigEndian.PutUint32(iso[urbHdrOffsetEp:], 1)
	binary.BigEndian.PutUint32(iso[urbHdrOffsetLength:], 8)
	binary.BigEndian.PutUint32(iso[urbHdrOffsetPackets:], 1)
	binary.BigEndian.PutUint32(iso[urbHdrSize+8+4:], 8)
	_, err = client.Write(iso)
	require.NoError(t, err)

	var reset [urbHdrSize]byte
	binary.BigEndian.PutUint32(reset[:], usbip.CmdSubmitCode)
	binary.BigEndian.PutUint32(reset[urbHdrOffsetSeqnum:], 2)
	copy(reset[urbHdrOffsetSetup:], []byte{0x01, 0x0b, 0, 0, 1, 0, 0, 0})
	_, err = client.Write(reset[:])
	require.NoError(t, err)

	select {
	case err := <-done:
		require.ErrorContains(t, err, "waiting for isochronous OUT")
	case <-time.After(time.Second):
		t.Fatal("SET_INTERFACE waited indefinitely for a reply the client never read")
	}
}
