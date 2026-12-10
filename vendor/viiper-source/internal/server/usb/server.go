package usb

import (
	"bufio"
	"bytes"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"slices"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/DualSenseClient/VIIPER/internal/log"
	"github.com/DualSenseClient/VIIPER/usb"
	"github.com/DualSenseClient/VIIPER/usbip"
	"github.com/DualSenseClient/VIIPER/virtualbus"
)

type batchingWriter struct {
	mu           sync.Mutex
	w            *bufio.Writer
	flushEvery   time.Duration
	flushAtBytes int
	stopCh       chan struct{}
	closeOnce    sync.Once
	err          error
}

const (
	retSubmitHeaderSize = 0x30

	// avoid windows socket overhead while keeping latency very low.
	writeBatcherBufferSize   = 256 * 1024
	writeBatcherFlushAtBytes = 64 * 1024
)

func newBatchingWriter(dst io.Writer, bufSize int, flushEvery time.Duration, flushAtBytes int) *batchingWriter {
	if bufSize <= 0 {
		bufSize = writeBatcherBufferSize
	}
	if flushAtBytes < 0 {
		flushAtBytes = 0
	}
	if flushAtBytes > bufSize {
		flushAtBytes = bufSize
	}
	bw := &batchingWriter{
		w:            bufio.NewWriterSize(dst, bufSize),
		flushEvery:   flushEvery,
		flushAtBytes: flushAtBytes,
		stopCh:       make(chan struct{}),
	}
	if flushEvery > 0 {
		go bw.flushLoop()
	}
	return bw
}

func (b *batchingWriter) flushLoop() {
	t := time.NewTicker(b.flushEvery)
	defer t.Stop()
	for {
		select {
		case <-t.C:
			_ = b.Flush()
		case <-b.stopCh:
			return
		}
	}
}

func (b *batchingWriter) Write(p []byte) (int, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.err != nil {
		return 0, b.err
	}

	n, err := b.w.Write(p)
	if err != nil {
		b.err = err
		return n, err
	}
	if b.flushAtBytes > 0 && b.w.Buffered() >= b.flushAtBytes {
		if err := b.w.Flush(); err != nil {
			b.err = err
			return n, err
		}
	}
	return n, nil
}

func (b *batchingWriter) Flush() error {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.err != nil {
		return b.err
	}
	if err := b.w.Flush(); err != nil {
		b.err = err
		return err
	}
	return nil
}

func (b *batchingWriter) Close() error {
	b.closeOnce.Do(func() {
		close(b.stopCh)
	})
	return b.Flush()
}

const (
	// USB standard request codes
	usbReqGetStatus        = 0x00
	usbReqClearFeature     = 0x01
	usbReqSetFeature       = 0x03
	usbReqSetAddress       = 0x05
	usbReqGetDescriptor    = 0x06
	usbReqSetDescriptor    = 0x07
	usbReqGetConfiguration = 0x08
	usbReqSetConfiguration = 0x09

	// USB descriptor types
	usbDescTypeDevice        = 0x01
	usbDescTypeConfiguration = 0x02
	usbDescTypeString        = 0x03
	usbDescTypeHID           = 0x21
	usbDescTypeHIDReport     = 0x22

	// USB request types (bmRequestType)
	usbReqTypeStandardToDevice    = 0x00
	usbReqTypeStandardToInterface = 0x81
	usbReqTypeStandardFromDevice  = 0x80
	usbReqTypeMask                = 0x60
	usbReqTypeClass               = 0x20

	// USB interface classes
	usbInterfaceClassHID = 0x03

	// HID class requests (bRequest)
	hidReqGetReport   = 0x01
	hidReqGetIdle     = 0x02
	hidReqGetProtocol = 0x03
	hidReqSetReport   = 0x09
	hidReqSetIdle     = 0x0A
	hidReqSetProtocol = 0x0B

	// HID class request types (bmRequestType)
	hidReqTypeIn  = 0xA1
	hidReqTypeOut = 0x21

	// wIndex low-byte interface selector mask.
	usbIfaceIndexMask = 0x00FF

	// USB configuration values
	usbConfigValueDefault   = 1
	usbConfigAttrBusPowered = 0x80
	usbConfigMaxPower100mA  = 50 // In units of 2mA

	// URB header field offsets
	urbHdrSize          = 0x30
	urbHdrOffsetCommand = 0x00
	urbHdrOffsetSeqnum  = 0x04
	urbHdrOffsetDevid   = 0x08
	urbHdrOffsetDir     = 0x0c
	urbHdrOffsetEp      = 0x10
	urbHdrOffsetUnlink  = 0x14
	urbHdrOffsetFlags   = 0x14
	urbHdrOffsetLength  = 0x18
	urbHdrOffsetPackets = 0x20
	urbHdrOffsetSetup   = 0x28

	// Isochronous packet descriptor framing (usbip protocol): each packet is
	// 16 bytes (offset, length, status, actual_length, big-endian) trailing
	// the transfer buffer in both CMD_SUBMIT and RET_SUBMIT.
	isoDescSize = 16
	// Upper bound for isochronous packets per URB. Full-speed 1ms audio uses
	// 1; this cap only rejects garbage before it can desync the stream.
	maxIsoPackets = 64

	// Standard header peek size
	headerPeekSize = 8

	// BUSID buffer size for import
	busIDSize = 32

	// Error codes
	errConnReset = -104 // -ECONNRESET
)

type Server struct {
	config    *ServerConfig
	logger    *slog.Logger
	rawLogger log.RawLogger
	busses    map[uint32]*virtualbus.VirtualBus
	busesMu   sync.Mutex
	ready     chan struct{}
	readyOnce sync.Once
	ln        net.Listener
}

func New(config ServerConfig, logger *slog.Logger, rawLogger log.RawLogger) *Server {
	return &Server{
		config:    &config,
		logger:    logger,
		rawLogger: rawLogger,
		busses:    make(map[uint32]*virtualbus.VirtualBus),
		ready:     make(chan struct{}),
	}
}

// AddBus registers a bus with the server. If the bus number is already present,
// an error is returned.
func (s *Server) AddBus(bus *virtualbus.VirtualBus) error {
	s.busesMu.Lock()
	defer s.busesMu.Unlock()
	if bus == nil {
		return fmt.Errorf("bus is nil")
	}
	if _, ok := s.busses[bus.BusID()]; ok {
		return fmt.Errorf("bus %d already registered", bus.BusID())
	}
	s.busses[bus.BusID()] = bus
	return nil
}

// RemoveBus unregisters a bus from the server.
func (s *Server) RemoveBus(busID uint32) error {
	s.busesMu.Lock()
	bus, ok := s.busses[busID]
	if !ok {
		s.busesMu.Unlock()
		return fmt.Errorf("bus %d not found", busID)
	}

	devices := bus.Devices()
	s.busesMu.Unlock()

	if len(devices) > 0 {
		s.logger.Warn(fmt.Sprintf("Removing non-empty bus %d with %d device(s) attached; removing devices", busID, len(devices)))
		for _, dev := range devices {
			_ = bus.Remove(dev)
		}
	}

	s.busesMu.Lock()
	delete(s.busses, busID)
	s.busesMu.Unlock()

	return bus.Close()
}

// RemoveDeviceByID removes a device by busId and cancels its connections.
func (s *Server) RemoveDeviceByID(busID uint32, deviceID string) error {
	s.busesMu.Lock()
	bus, ok := s.busses[busID]
	s.busesMu.Unlock()

	if !ok {
		return fmt.Errorf("bus %d not found", busID)
	}
	err := bus.RemoveDeviceByID(deviceID)
	if err != nil {
		return err
	}

	if emptyCtx := bus.GetBusEmptyContext(); emptyCtx != nil {
		go func() {
			slog.Debug("Started bus cleanup goroutine (RemoveDeviceByID)")
			select {
			case <-emptyCtx.Done():
				// Cancelled - a new device was added
				return
			case <-time.After(s.config.BusCleanupTimeout):
				if b := s.GetBus(busID); b != nil && len(b.Devices()) == 0 {
					if err := s.RemoveBus(busID); err != nil {
						s.logger.Error("timeout: failed to remove empty bus", "busID", busID, "error", err)
					} else {
						s.logger.Info("timeout: removed empty bus", "busID", busID)
					}
				}
			}
		}()
	} else {
		s.logger.Debug("No bus empty context; Cleaning bus immediately")
		if b := s.GetBus(busID); b != nil && len(b.Devices()) == 0 {
			if err := s.RemoveBus(busID); err != nil {
				s.logger.Error("timeout: failed to remove empty bus", "busID", busID, "error", err)
			} else {
				s.logger.Info("timeout: removed empty bus", "busID", busID)
			}
		}
	}

	return nil
}

// ListBuses returns a snapshot of active bus numbers.
func (s *Server) ListBuses() []uint32 {
	s.busesMu.Lock()
	defer s.busesMu.Unlock()
	out := make([]uint32, 0, len(s.busses))
	for k := range s.busses {
		out = append(out, k)
	}
	return out
}

// GetBus returns a bus by ID or nil if not present.
func (s *Server) GetBus(busID uint32) *virtualbus.VirtualBus {
	s.busesMu.Lock()
	defer s.busesMu.Unlock()
	return s.busses[busID]
}

func (s *Server) NextFreeBusID() uint32 {
	s.busesMu.Lock()
	defer s.busesMu.Unlock()
	var id uint32 = 1
	for {
		if _, exists := s.busses[id]; !exists {
			return id
		}
		id++
	}
}

func (s *Server) Addr() string {
	if s.ln != nil {
		return s.ln.Addr().String()
	}
	if s.config != nil {
		return s.config.Addr
	}
	return ""
}

// ListenAndServe starts the USB-IP server and handles incoming connections.
func (s *Server) ListenAndServe() error {
	ln, err := net.Listen("tcp", s.config.Addr)
	if err != nil {
		return err
	}
	s.ln = ln
	s.config.Addr = ln.Addr().String()
	s.readyOnce.Do(func() { close(s.ready) })
	s.logger.Info("USBIP server listening", "addr", s.config.Addr)
	for {
		c, err := ln.Accept()
		if err != nil {
			if errors.Is(err, net.ErrClosed) || strings.Contains(strings.ToLower(err.Error()), "use of closed network connection") {
				s.logger.Info("USBIP server stopped")
				return nil
			}
			s.logger.Error("Accept error", "error", err)
			continue
		}
		if tcpConn, ok := c.(*net.TCPConn); ok {
			if err := tcpConn.SetNoDelay(true); err != nil {
				s.logger.Warn("failed to set TCP_NODELAY", "error", err)
			}
		}
		s.logger.Info("Client connected", "remote", c.RemoteAddr())
		go func() {
			if err := s.handleConn(c); err != nil {
				if isClientDisconnect(err) {
					s.logger.Info("Client disconnected", "error", err)
				} else {
					s.logger.Error("Connection handler error", "error", err)
				}
			}
		}()
	}
}

// Ready returns a channel that is closed once the server has successfully bound
// to its listen address and is ready to accept connections.
func (s *Server) Ready() <-chan struct{} { return s.ready }

// Close stops the USB server by closing its listener.
func (s *Server) Close() error {
	if s.ln != nil {
		return s.ln.Close()
	}
	return nil
}

// GetListenPort extracts and returns the port number from the server's listen address.
func (s *Server) GetListenPort() uint16 {
	addr := s.Addr()
	_, portStr, err := net.SplitHostPort(addr)
	if err != nil {
		return 0
	}
	port, err := strconv.ParseUint(portStr, 10, 16)
	if err != nil {
		return 0
	}
	return uint16(port)
}

// --

func (s *Server) handleConn(conn net.Conn) error {
	defer conn.Close() //nolint:errcheck
	conn = &logConn{Conn: conn, s: s}
	if err := conn.SetDeadline(time.Now().Add(s.config.ConnectionTimeout)); err != nil {
		s.logger.Warn("Failed to set deadline", "error", err)
	}

	// Peek first 8 bytes to determine management op or URB stream.
	var hdrBuf [headerPeekSize]byte
	if err := usbip.ReadExactly(conn, hdrBuf[:]); err != nil {
		return fmt.Errorf("read header: %w", err)
	}

	ver := binary.BigEndian.Uint16(hdrBuf[0:2])
	code := binary.BigEndian.Uint16(hdrBuf[2:4])

	if ver == usbip.Version && (code == usbip.OpReqDevlist || code == usbip.OpReqImport) {
		switch code {
		case usbip.OpReqDevlist:
			s.logger.Info("OP_REQ_DEVLIST")
			return s.handleDevList(conn)
		case usbip.OpReqImport:
			s.logger.Info("OP_REQ_IMPORT")
			dev, err := s.handleImport(conn)
			if err != nil {
				return fmt.Errorf("handle import: %w", err)
			}
			return s.handleUrbStream(conn, dev)
		}
	}

	return fmt.Errorf("protocol violation: client sent URB data without OP_REQ_IMPORT")
}

func (s *Server) handleDevList(conn net.Conn) error {
	_ = conn.SetDeadline(time.Time{})
	var buf bytes.Buffer
	rep := usbip.MgmtHeader{Version: usbip.Version, Command: usbip.OpRepDevlist, Status: 0}
	_ = rep.Write(&buf)
	metas := s.getAllDeviceMetas()
	n := uint32(len(metas))
	dlh := usbip.DevListReplyHeader{NDevices: n}
	_ = dlh.Write(&buf)
	for _, m := range metas {
		desc := m.Dev.GetDescriptor()
		meta := m.Meta

		exp := usbip.ExportedDevice{
			ExportMeta:          meta,
			Speed:               desc.Device.Speed,
			IDVendor:            desc.Device.IDVendor,
			IDProduct:           desc.Device.IDProduct,
			BcdDevice:           desc.Device.BcdDevice,
			BDeviceClass:        desc.Device.BDeviceClass,
			BDeviceSubClass:     desc.Device.BDeviceSubClass,
			BDeviceProtocol:     desc.Device.BDeviceProtocol,
			BConfigurationValue: usbConfigValueDefault,
			BNumConfigurations:  desc.Device.BNumConfigurations,
			BNumInterfaces:      desc.NumInterfaces(),
		}

		for _, iface := range descriptorListInterfaces(desc) {
			exp.Interfaces = append(exp.Interfaces, usbip.InterfaceDesc{
				Class:    iface.Descriptor.BInterfaceClass,
				SubClass: iface.Descriptor.BInterfaceSubClass,
				Protocol: iface.Descriptor.BInterfaceProtocol,
			})
		}
		_ = exp.WriteDevlist(&buf)
	}
	if _, err := conn.Write(buf.Bytes()); err != nil {
		return fmt.Errorf("write devlist: %w", err)
	}
	return nil
}

func (s *Server) handleImport(conn net.Conn) (usb.Device, error) {
	var rest [busIDSize]byte
	if err := usbip.ReadExactly(conn, rest[:]); err != nil {
		return nil, fmt.Errorf("read import busid: %w", err)
	}
	reqBus := string(rest[:bytes.IndexByte(rest[:], 0)])
	s.logger.Info("Import request", "busid", reqBus)
	var chosen usb.Device
	var chosenMeta *usbip.ExportMeta
	var chosenDesc *usb.Descriptor
	for _, m := range s.getAllDeviceMetas() {
		meta := m.Meta
		end := bytes.IndexByte(meta.USBBusID[:], 0)
		bid := string(meta.USBBusID[:end])
		if bid == reqBus {
			chosen = m.Dev
			chosenMeta = &meta
			chosenDesc = m.Dev.GetDescriptor()
			break
		}
	}
	if chosen == nil || chosenMeta == nil || chosenDesc == nil {
		return nil, fmt.Errorf("no device matches busid %s", reqBus)
	}
	var buf bytes.Buffer
	rep := usbip.MgmtHeader{Version: usbip.Version, Command: usbip.OpRepImport, Status: 0}
	_ = rep.Write(&buf)
	exp := usbip.ExportedDevice{
		ExportMeta:          *chosenMeta,
		Speed:               chosenDesc.Device.Speed,
		IDVendor:            chosenDesc.Device.IDVendor,
		IDProduct:           chosenDesc.Device.IDProduct,
		BcdDevice:           chosenDesc.Device.BcdDevice,
		BDeviceClass:        chosenDesc.Device.BDeviceClass,
		BDeviceSubClass:     chosenDesc.Device.BDeviceSubClass,
		BDeviceProtocol:     chosenDesc.Device.BDeviceProtocol,
		BConfigurationValue: usbConfigValueDefault,
		BNumConfigurations:  chosenDesc.Device.BNumConfigurations,
		BNumInterfaces:      chosenDesc.NumInterfaces(),
	}
	for _, iface := range descriptorListInterfaces(chosenDesc) {
		exp.Interfaces = append(exp.Interfaces, usbip.InterfaceDesc{
			Class:    iface.Descriptor.BInterfaceClass,
			SubClass: iface.Descriptor.BInterfaceSubClass,
			Protocol: iface.Descriptor.BInterfaceProtocol,
		})
	}
	_ = exp.WriteImport(&buf)
	if _, err := conn.Write(buf.Bytes()); err != nil {
		return nil, fmt.Errorf("write import reply failed: %w", err)
	}
	return chosen, nil
}

// getAllDeviceMetas aggregates device metas from all registered busses.
func (s *Server) getAllDeviceMetas() []virtualbus.DeviceMeta {
	s.busesMu.Lock()
	defer s.busesMu.Unlock()
	out := []virtualbus.DeviceMeta{}
	for _, b := range s.busses {
		out = append(out, b.GetAllDeviceMetas()...)
	}
	return out
}

type logConn struct {
	net.Conn
	s *Server
}

func (lc *logConn) Read(p []byte) (int, error) {
	n, err := lc.Conn.Read(p)
	if n > 0 && lc.s.rawLogger != nil {
		lc.s.rawLogger.Log(true, p[:n])
	}
	return n, err
}

func (lc *logConn) Write(p []byte) (int, error) {
	n, err := lc.Conn.Write(p)
	if n > 0 && lc.s.rawLogger != nil {
		lc.s.rawLogger.Log(false, p[:n])
	}
	return n, err
}

func (s *Server) handleUrbStream(conn net.Conn, dev usb.Device) error {
	_ = conn.SetDeadline(time.Time{})

	var writer io.Writer
	var bw *batchingWriter
	if s.config.WriteBatchFlushInterval > 0 {
		bw = newBatchingWriter(conn, writeBatcherBufferSize, s.config.WriteBatchFlushInterval, writeBatcherFlushAtBytes)
		writer = bw
		defer func() { _ = bw.Close() }()
	} else {
		writer = conn
	}

	var owningBus *virtualbus.VirtualBus
	for _, b := range s.busses {
		devices := b.Devices()
		if slices.Contains(devices, dev) {
			owningBus = b
		}
		if owningBus != nil {
			break
		}
	}
	if owningBus == nil {
		return fmt.Errorf("device does not belong to any bus")
	}

	ctx := owningBus.GetDeviceContext(dev)
	if ctx == nil {
		return fmt.Errorf("no device context available from bus")
	}

	stopUnblockRead := context.AfterFunc(ctx, func() {
		_ = conn.SetDeadline(time.Now())
	})
	defer stopUnblockRead()

	var workers sync.WaitGroup
	defer func() {
		// Bound in-flight writes and the final batch flush on a stalled peer.
		_ = conn.SetWriteDeadline(time.Now().Add(100 * time.Millisecond))
		workers.Wait()
	}()
	connCtx, connCancel := context.WithCancel(ctx)
	defer connCancel()

	var writeMu sync.Mutex
	var retOut bytes.Buffer
	retOut.Grow(retSubmitHeaderSize)
	writeRetLocked := func(seq uint32, status int32, actualLen uint32, respData []byte, flush bool, nPkts uint32, isoReq []byte, isoActualTotal uint32, packetActuals []uint32) error {
		ret := usbip.RetSubmit{
			Basic:           usbip.HeaderBasic{Command: usbip.RetSubmitCode, Seqnum: seq, Devid: 0, Dir: 0, Ep: 0},
			Status:          status,
			ActualLength:    actualLen,
			StartFrame:      0,
			NumberOfPackets: nPkts,
			ErrorCount:      0,
		}
		retOut.Reset()
		if err := ret.Write(&retOut); err != nil {
			return fmt.Errorf("build RET_SUBMIT header: %w", err)
		}
		if _, err := writer.Write(retOut.Bytes()); err != nil {
			return fmt.Errorf("write RET_SUBMIT: %w", err)
		}
		if len(respData) > 0 {
			if _, err := writer.Write(respData); err != nil {
				return fmt.Errorf("write RET_SUBMIT payload: %w", err)
			}
		}
		if nPkts > 0 {
			if _, err := writer.Write(buildIsoReply(isoReq, nPkts, isoActualTotal, packetActuals)); err != nil {
				return fmt.Errorf("write RET_SUBMIT iso descriptors: %w", err)
			}
		}
		if flush && bw != nil {
			if err := bw.Flush(); err != nil {
				return fmt.Errorf("flush response: %w", err)
			}
		}
		return nil
	}
	writeRet := func(seq, actualLen uint32, respData []byte, flush bool, nPkts uint32, isoReq []byte, isoActualTotal uint32, packetActuals []uint32) error {
		writeMu.Lock()
		defer writeMu.Unlock()
		return writeRetLocked(seq, 0, actualLen, respData, flush, nPkts, isoReq, isoActualTotal, packetActuals)
	}

	type pendingUrb struct {
		cancel    context.CancelFunc
		deliverMu sync.Mutex
		unlinked  bool
	}
	var pendingMu sync.Mutex
	pending := map[uint32]*pendingUrb{}

	type isocOutStream struct {
		ctx          context.Context
		cancel       context.CancelFunc
		deliverTail  <-chan struct{}
		completeTail <-chan struct{}
	}
	// The read loop owns these maps. Multi-packet IN URBs must consume contiguous
	// audio in submission order, and paced OUT deliveries and completions must
	// finish in submission order.
	isocInTail := make(map[uint32]<-chan struct{})
	isocOutStreams := make(map[uint32]*isocOutStream)

	// completePendingRet atomically claims pending[seq] and emits RET_SUBMIT
	// under writeMu so CMD_UNLINK can never emit a racing RET_UNLINK(0) ahead
	// of RET_SUBMIT or double-reply for the same sequence number.
	completePendingRet := func(seq uint32, status int32, actualLen uint32, respData []byte, flush bool, nPkts uint32, isoReq []byte, isoActualTotal uint32, packetActuals []uint32) error {
		writeMu.Lock()
		defer writeMu.Unlock()
		pendingMu.Lock()
		_, stillPending := pending[seq]
		delete(pending, seq)
		pendingMu.Unlock()
		if !stillPending || connCtx.Err() != nil {
			return nil
		}
		return writeRetLocked(seq, status, actualLen, respData, flush, nPkts, isoReq, isoActualTotal, packetActuals)
	}

	var respMu sync.Mutex
	lastInResp := map[uint32][]byte{}

	// One frame clock per isochronous endpoint, shared by concurrent URBs.
	var isocPacers sync.Map // uint32 (ep) -> *isocPacer

	var outPayloadScratch []byte

	for {
		select {
		case <-ctx.Done():
			s.logger.Info("device removed, closing URB stream")
			busID := owningBus.BusID()
			if emptyCtx := owningBus.GetBusEmptyContext(); emptyCtx != nil {
				go func() {
					slog.Debug("Started bus cleanup goroutine (HandleUrbStream ctx.Done)")
					select {
					case <-emptyCtx.Done():
						// Cancelled - a new device was added
						return
					case <-time.After(s.config.BusCleanupTimeout):
						if b := s.GetBus(busID); b != nil && len(b.Devices()) == 0 {
							if err := s.RemoveBus(busID); err != nil {
								s.logger.Error("timeout: failed to remove empty bus", "busID", busID, "error", err)
							} else {
								s.logger.Info("timeout: removed empty bus", "busID", busID)
							}
						}
					}
				}()
			} else {
				s.logger.Debug("No bus empty context; Cleaning bus immediately")
				if b := s.GetBus(busID); b != nil && len(b.Devices()) == 0 {
					if err := s.RemoveBus(busID); err != nil {
						s.logger.Error("timeout: failed to remove empty bus", "busID", busID, "error", err)
					} else {
						s.logger.Info("timeout: removed empty bus", "busID", busID)
					}
				}
			}
			return nil
		default:
		}

		var hdr [urbHdrSize]byte
		if err := usbip.ReadExactly(conn, hdr[:]); err != nil {
			if ctx.Err() != nil {
				continue
			}
			return fmt.Errorf("read URB header: %w", err)
		}
		cmd := binary.BigEndian.Uint32(hdr[urbHdrOffsetCommand : urbHdrOffsetCommand+4])
		seq := binary.BigEndian.Uint32(hdr[urbHdrOffsetSeqnum : urbHdrOffsetSeqnum+4])
		dir := binary.BigEndian.Uint32(hdr[urbHdrOffsetDir : urbHdrOffsetDir+4])
		ep := binary.BigEndian.Uint32(hdr[urbHdrOffsetEp : urbHdrOffsetEp+4])
		if cmd == usbip.CmdUnlinkCode {
			unlinkSeq := binary.BigEndian.Uint32(hdr[urbHdrOffsetUnlink : urbHdrOffsetUnlink+4])
			s.logger.Debug("USBIP_CMD_UNLINK", "seq", seq, "unlink", unlinkSeq)
			// Hold writeMu across claim + delivery fence + RET_UNLINK write so
			// RET_UNLINK(0) can never overtake RET_SUBMIT on the wire and a
			// cancelled OUT URB cannot deliver PCM after RET_UNLINK is sent.
			writeMu.Lock()
			pendingMu.Lock()
			entry, found := pending[unlinkSeq]
			if found {
				delete(pending, unlinkSeq)
			}
			pendingMu.Unlock()
			// -ECONNRESET signals the URB was unlinked before completion;
			// status 0 means it already completed normally.
			status := int32(0)
			if found {
				entry.cancel()
				entry.deliverMu.Lock()
				entry.unlinked = true
				entry.deliverMu.Unlock()
				status = errConnReset
			}
			ret := usbip.RetUnlink{Basic: usbip.HeaderBasic{Command: usbip.RetUnlinkCode, Seqnum: seq, Devid: 0, Dir: 0, Ep: 0}, Status: status}
			_ = ret.Write(writer)
			if bw != nil {
				_ = bw.Flush()
			}
			writeMu.Unlock()
			continue
		}
		if cmd != usbip.CmdSubmitCode {
			devid := binary.BigEndian.Uint32(hdr[urbHdrOffsetDevid : urbHdrOffsetDevid+4])
			return fmt.Errorf("unsupported cmd %d (seq=%d, devid=%d)", cmd, seq, devid)
		}
		xferLen := binary.BigEndian.Uint32(hdr[urbHdrOffsetLength : urbHdrOffsetLength+4])
		nPkts := binary.BigEndian.Uint32(hdr[urbHdrOffsetPackets : urbHdrOffsetPackets+4])
		// Packet descriptors only exist on the wire for isochronous
		// endpoints. Other endpoints may carry arbitrary values in the
		// number_of_packets field (usbip-win2 sends 0xFFFFFFFF on control
		// traffic); the field must be ignored there to stay in sync.
		if !isIsochronousEndpoint(dev.GetDescriptor(), ep, dir) {
			nPkts = 0
		} else if nPkts > maxIsoPackets {
			return fmt.Errorf("isoc packet count %d exceeds limit %d (seq=%d)", nPkts, maxIsoPackets, seq)
		}
		setup := hdr[urbHdrOffsetSetup:urbHdrSize]

		var outPayload []byte
		if dir == usbip.DirOut && xferLen > 0 {
			if cap(outPayloadScratch) < int(xferLen) {
				outPayloadScratch = make([]byte, xferLen)
			}
			outPayload = outPayloadScratch[:xferLen]
			if err := usbip.ReadExactly(conn, outPayload); err != nil {
				return fmt.Errorf("read OUT payload: %w", err)
			}
		}

		// Isochronous transfers append one 16-byte packet descriptor per
		// packet after the transfer buffer in both directions. They must be
		// consumed here: leaving them unread desyncs the stream and the next
		// header parses as garbage (observed as "unsupported cmd 0").
		var isoReq []byte
		if nPkts > 0 {
			isoReq = make([]byte, nPkts*isoDescSize)
			if err := usbip.ReadExactly(conn, isoReq); err != nil {
				return fmt.Errorf("read iso descriptors: %w", err)
			}
		}

		isoc := isIsochronousEndpoint(dev.GetDescriptor(), ep, dir)

		if dir == usbip.DirIn && ep != 0 {
			urbCtx, urbCancel := context.WithCancel(connCtx)
			pendingMu.Lock()
			pending[seq] = &pendingUrb{cancel: urbCancel}
			pendingMu.Unlock()
			interval := endpointInterval(dev.GetDescriptor(), ep)
			var pacer *isocPacer
			var previous <-chan struct{}
			var completed chan struct{}
			if isoc && nPkts > 0 {
				p, _ := isocPacers.LoadOrStore(ep, &isocPacer{})
				pacer = p.(*isocPacer)
				previous = isocInTail[ep]
				completed = make(chan struct{})
				isocInTail[ep] = completed
			}

			workers.Add(1)
			go func(seq, ep, dir uint32, nPkts uint32, isoReq []byte) {
				defer workers.Done()
				defer urbCancel()
				if completed != nil {
					defer close(completed)
					// Even a cancelled queued URB must retain its place in the
					// chain until its predecessor finishes, or the next URB can
					// overtake that predecessor and scramble the PCM again.
					if previous != nil {
						<-previous
					}
					if urbCtx.Err() != nil {
						return
					}
				}
				var respData []byte
				var packetActuals []uint32
				if pacer != nil {
					packetActuals = make([]uint32, nPkts)
					// Isochronous IN: one packet per USB frame. Each packet is a
					// separate service opportunity, so the device is asked once
					// per frame and the reply is held until that frame elapses.
					// This keeps the host consuming the stream at its real rate
					// and lets a multi-packet URB carry a real frame per packet
					// instead of one frame followed by silence.
					for i := uint32(0); i < nPkts; i++ {
						if !pacer.wait(urbCtx, 1) {
							return
						}
						part := s.processSubmit(urbCtx, dev, ep, dir, nil, nil)
						if urbCtx.Err() != nil {
							return
						}
						requested := binary.BigEndian.Uint32(isoReq[i*isoDescSize+4 : i*isoDescSize+8])
						actual := min(uint32(len(part)), requested)
						packetActuals[i] = actual
						part = part[:actual]
						respData = append(respData, part...)
					}
				} else {
					for {
						attemptCtx, attemptCancel := urbCtx, context.CancelFunc(func() {})
						if interval > 0 {
							attemptCtx, attemptCancel = context.WithTimeout(urbCtx, interval)
						}
						respData = s.processSubmit(attemptCtx, dev, ep, dir, nil, nil)
						expired := respData == nil && errors.Is(attemptCtx.Err(), context.DeadlineExceeded)
						attemptCancel()

						if urbCtx.Err() != nil {
							return
						}
						if respData != nil {
							respMu.Lock()
							lastInResp[ep] = append([]byte(nil), respData...)
							respMu.Unlock()
							break
						}
						if expired {
							respMu.Lock()
							cached, ok := lastInResp[ep]
							respMu.Unlock()
							if ok {
								respData = cached
								break
							}
							continue
						}
						// Device answered "no data" without blocking.
						<-urbCtx.Done()
						return
					}
				}

				if err := completePendingRet(seq, 0, uint32(len(respData)), respData, true, nPkts, isoReq, uint32(len(respData)), packetActuals); err != nil {
					if isClientDisconnect(err) {
						s.logger.Debug("URB completion after disconnect", "seq", seq, "error", err)
					} else {
						s.logger.Error("write async RET_SUBMIT", "seq", seq, "error", err)
					}
				}
			}(seq, ep, dir, nPkts, isoReq)
			continue
		}

		// Isochronous OUT reserves its USB frame window [start, due) in submission
		// order, delivers PCM to the device at the slot start (removing a full
		// URB-duration delay without bursting pipelined URBs into the feeder), and
		// paces RET_SUBMIT completions to the slot end in submission order.
		if isoc && dir == usbip.DirOut && ep != 0 && nPkts > 0 {
			p, _ := isocPacers.LoadOrStore(ep, &isocPacer{})
			pacer := p.(*isocPacer)
			stream, ok := isocOutStreams[ep]
			if !ok {
				stCtx, stCancel := context.WithCancel(connCtx)
				stream = &isocOutStream{ctx: stCtx, cancel: stCancel}
				isocOutStreams[ep] = stream
			}
			// The payload aliases the reusable read scratch buffer, so copy it
			// before returning to the read loop.
			payloadCopy := append([]byte(nil), outPayload...)
			xferLen := uint32(len(payloadCopy))
			start, due := pacer.reserveWindow(nPkts)
			prevDeliver := stream.deliverTail
			delivered := make(chan struct{})
			stream.deliverTail = delivered
			previous := stream.completeTail
			completed := make(chan struct{})
			stream.completeTail = completed
			streamCtx := stream.ctx
			urbCtx, urbCancel := context.WithCancel(streamCtx)
			entry := &pendingUrb{cancel: urbCancel}
			pendingMu.Lock()
			pending[seq] = entry
			pendingMu.Unlock()
			workers.Add(1)
			go func(seq, ep, dir, xferLen, nPkts uint32, payloadCopy, isoReq []byte, start, due time.Time, streamCtx context.Context, entry *pendingUrb, prevDeliver <-chan struct{}, delivered chan struct{}, previous <-chan struct{}, completed chan struct{}) {
				defer workers.Done()
				defer close(completed)
				defer urbCancel()
				deliveredClosed := false
				closeDelivered := func() {
					if !deliveredClosed {
						deliveredClosed = true
						close(delivered)
					}
				}
				defer closeDelivered()

				pacedStart := waitUntil(urbCtx, start)
				// Even a cancelled URB must wait for its predecessor's delivery
				// before releasing its successor so PCM never arrives out of order.
				if prevDeliver != nil {
					<-prevDeliver
				}
				if pacedStart && urbCtx.Err() == nil {
					entry.deliverMu.Lock()
					if !entry.unlinked && urbCtx.Err() == nil {
						_ = s.processSubmit(urbCtx, dev, ep, dir, nil, payloadCopy)
					}
					entry.deliverMu.Unlock()
				}
				closeDelivered()

				paced := waitUntil(urbCtx, due)
				// Even a cancelled URB must wait for its predecessor before
				// releasing its successor so RET_SUBMIT completions stay ordered.
				if previous != nil {
					<-previous
				}
				if connCtx.Err() != nil {
					pendingMu.Lock()
					delete(pending, seq)
					pendingMu.Unlock()
					return
				}
				if paced && urbCtx.Err() == nil {
					if err := completePendingRet(seq, 0, xferLen, nil, true, nPkts, isoReq, xferLen, nil); err != nil {
						if isClientDisconnect(err) {
							s.logger.Debug("URB completion after disconnect", "seq", seq, "error", err)
						} else {
							s.logger.Error("write async RET_SUBMIT", "seq", seq, "error", err)
						}
					}
					return
				}
				if streamCtx.Err() != nil {
					// Aborted by SET_INTERFACE while still pending (not unlinked):
					// retire the URB cleanly with -ECONNRESET before the reset replies.
					if err := completePendingRet(seq, errConnReset, 0, nil, true, nPkts, isoReq, 0, nil); err != nil {
						if isClientDisconnect(err) {
							s.logger.Debug("URB abort completion after disconnect", "seq", seq, "error", err)
						} else {
							s.logger.Error("write aborted RET_SUBMIT", "seq", seq, "error", err)
						}
					}
					return
				}
				pendingMu.Lock()
				delete(pending, seq)
				pendingMu.Unlock()
			}(seq, ep, dir, xferLen, nPkts, payloadCopy, isoReq, start, due, streamCtx, entry, prevDeliver, delivered, previous, completed)
			continue
		}

		// Fence and reset per-endpoint isochronous OUT workers on SET_INTERFACE
		// before forwarding the control transfer so old PCM can never land after
		// the reset and un-unlinked URBs retire cleanly with -ECONNRESET.
		if ep == 0 && len(setup) == 8 && setup[0] == 0x01 && setup[1] == 0x0b {
			ifaceNum := setup[4]
			for _, iface := range dev.GetDescriptor().Interfaces {
				if iface.Descriptor.BInterfaceNumber != ifaceNum {
					continue
				}
				for _, epDesc := range iface.Endpoints {
					if epDesc.BMAttributes&0x03 == 0x01 && epDesc.BEndpointAddress&0x80 == 0 {
						outEp := uint32(epDesc.BEndpointAddress & 0x7f)
						if st, ok := isocOutStreams[outEp]; ok {
							st.cancel()
							// Completion also fences PCM delivery. A stalled client
							// must not hold the read loop in this wait indefinitely.
							timer := time.NewTimer(250 * time.Millisecond)
							select {
							case <-st.completeTail:
								timer.Stop()
							case <-connCtx.Done():
								timer.Stop()
								return connCtx.Err()
							case <-timer.C:
								return fmt.Errorf("SET_INTERFACE: waiting for isochronous OUT endpoint %d: %w", outEp, context.DeadlineExceeded)
							}
							delete(isocOutStreams, outEp)
						}
						isocPacers.Delete(outEp)
					}
				}
			}
		}

		// EP0 and non-isochronous OUT transfers never block and are handled in order.
		respData := s.processSubmit(ctx, dev, ep, dir, setup, outPayload)
		actualLen := uint32(len(respData))
		isoActual := uint32(len(respData))
		if dir == usbip.DirOut {
			actualLen = uint32(len(outPayload))
			isoActual = uint32(len(outPayload))
			respData = nil
		}
		if err := writeRet(seq, actualLen, respData, ep == 0, nPkts, isoReq, isoActual, nil); err != nil {
			return err
		}
	}
}

// buildIsoReply encodes the isochronous packet descriptors for RET_SUBMIT:
// Wire order is offset, length, actual_length, status (Linux USB/IP).
// IN uses the bytes returned at each service opportunity: an async 196-byte
// request can receive 192 bytes in every packet, not 196/196/196/180.
// OUT falls back to distributing the accepted transfer length.
func buildIsoReply(tmpl []byte, nPkts uint32, actualTotal uint32, packetActuals []uint32) []byte {
	out := make([]byte, len(tmpl))
	copy(out, tmpl)
	remaining := actualTotal
	for i := uint32(0); i < nPkts; i++ {
		o := i * isoDescSize
		reqLen := binary.BigEndian.Uint32(out[o+4 : o+8])
		actual := reqLen
		if packetActuals != nil {
			actual = min(actual, packetActuals[i])
		}
		if actual > remaining {
			actual = remaining
		}
		remaining -= actual
		binary.BigEndian.PutUint32(out[o+8:o+12], actual)
		binary.BigEndian.PutUint32(out[o+12:o+16], 0)
	}
	return out
}

// isIsochronousEndpoint reports whether ep (endpoint number; direction from
// dir) is an isochronous endpoint in desc. Only isochronous transfers carry
// packet descriptors on the wire.
func isIsochronousEndpoint(desc *usb.Descriptor, ep uint32, dir uint32) bool {
	if ep == 0 {
		return false
	}
	addr := uint8(ep)
	if dir == usbip.DirIn {
		addr |= 0x80
	}
	for i := range desc.Interfaces {
		for _, epDesc := range desc.Interfaces[i].Endpoints {
			if epDesc.BEndpointAddress != addr {
				continue
			}
			return epDesc.BMAttributes&0x03 == 0x01
		}
	}
	return false
}

func endpointInterval(desc *usb.Descriptor, ep uint32) time.Duration {
	epAddr := uint8(ep) | 0x80
	for i := range desc.Interfaces {
		for _, epDesc := range desc.Interfaces[i].Endpoints {
			if epDesc.BEndpointAddress != epAddr {
				continue
			}
			switch epDesc.BMAttributes & 0x03 {
			case 0x03, 0x01: // interrupt + isochronous
				return time.Duration(epDesc.BInterval) * time.Millisecond
			}
		}
	}
	return 0
}

// usbFrameInterval is one full-speed USB frame: the isochronous service
// interval. A device with BInterval 1 is polled once per frame, so a URB
// carrying N packets occupies N frames.
const usbFrameInterval = time.Millisecond

// isocPacer models the USB frame clock for isochronous transfers. Without it
// URBs complete in microseconds: the host (usbaudio.sys) then consumes
// audio as fast as it can submit, advancing its stream position at CPU speed.
// Anything slaved to the audio clock — video players, games — runs fast.
// One packet of a URB belongs to one USB frame; the reply may only be sent
// after that frame has elapsed. URBs are tracked independently, so the host
// can pipeline several while each is still held for its own frames.
type isocPacer struct {
	mu   sync.Mutex
	last time.Time
}

// reserveWindowAt claims nPackets USB frame slots relative to now, returning
// the slot start (when payload delivery begins) and the wall-clock deadline
// when those frames complete. When the host fell behind the previous slot end,
// anchoring start to now keeps consecutive late arrivals spaced by d instead
// of bursting two payloads back-to-back.
func (p *isocPacer) reserveWindowAt(now time.Time, nPackets uint32) (time.Time, time.Time) {
	if nPackets == 0 {
		return time.Time{}, time.Time{}
	}
	d := time.Duration(nPackets) * usbFrameInterval
	p.mu.Lock()
	start := p.last
	if start.IsZero() || now.After(start) {
		start = now
	}
	due := start.Add(d)
	p.last = due
	p.mu.Unlock()
	return start, due
}

// reserveWindow claims the next nPackets USB frame slots in submission order
// and returns the [start, due) window for delivery and completion.
func (p *isocPacer) reserveWindow(nPackets uint32) (time.Time, time.Time) {
	return p.reserveWindowAt(time.Now(), nPackets)
}

// reserveAt claims nPackets USB frame slots relative to now, returning the
// wall-clock deadline when those frames complete.
func (p *isocPacer) reserveAt(now time.Time, nPackets uint32) time.Time {
	if nPackets == 0 {
		return time.Time{}
	}
	d := time.Duration(nPackets) * usbFrameInterval
	p.mu.Lock()
	start := p.last
	if start.IsZero() || now.Sub(start) >= d {
		// Idle (or backlogged by more than this URB's own duration): this
		// URB anchors the next frame slot from now.
		start = now
	}
	due := start.Add(d)
	p.last = due
	p.mu.Unlock()
	return due
}

// reserve claims the next nPackets USB frame slots in submission order and
// returns the wall-clock deadline when those frames complete.
func (p *isocPacer) reserve(nPackets uint32) time.Time {
	return p.reserveAt(time.Now(), nPackets)
}

func waitUntil(ctx context.Context, due time.Time) bool {
	if due.IsZero() {
		return true
	}
	wait := time.Until(due)
	if wait <= 0 {
		return true
	}
	t := time.NewTimer(wait)
	defer t.Stop()
	select {
	case <-t.C:
		return true
	case <-ctx.Done():
		return false
	}
}

// wait blocks until nPackets USB frames have elapsed since the previous
// reservation, or until ctx is cancelled. Returns false when cancelled.
func (p *isocPacer) wait(ctx context.Context, nPackets uint32) bool {
	return waitUntil(ctx, p.reserve(nPackets))
}

// isClientDisconnect tests whether an error represents a normal client
// disconnect (EOF, ECONNRESET, broken pipe, or the Windows WSAECONNRESET
// translated error). We treat those as normal client disconnects and log
// them at Info level instead of Error.
func isClientDisconnect(err error) bool {
	if err == nil {
		return false
	}
	if errors.Is(err, io.EOF) || errors.Is(err, net.ErrClosed) {
		return true
	}
	var opErr *net.OpError
	if errors.As(err, &opErr) {
		switch t := opErr.Err.(type) {
		case syscall.Errno:
			if t == syscall.ECONNRESET || t == syscall.EPIPE {
				return true
			}
		}
	}
	e := strings.ToLower(err.Error())
	if strings.Contains(e, "connection reset by peer") || strings.Contains(e, "forcibly closed") || strings.Contains(e, "use of closed network connection") || strings.Contains(e, "aborted") {
		return true
	}
	return false
}

func (s *Server) processSubmit(ctx context.Context, dev usb.Device, ep uint32, dir uint32, setup []byte, out []byte) []byte {
	if ep != 0 {
		return dev.HandleTransfer(ctx, ep, dir, out)
	}
	if len(setup) != 8 {
		s.logger.Debug("EP0 submit with invalid setup size", "setupLen", len(setup), "setup", setup)
		return nil
	}
	bm := setup[0]
	breq := setup[1]
	wValue := binary.LittleEndian.Uint16(setup[2:4])
	wIndex := binary.LittleEndian.Uint16(setup[4:6])
	wLength := binary.LittleEndian.Uint16(setup[6:8])

	if breq == usbReqGetStatus {
		return []byte{0x00, 0x00}
	}
	if breq == usbReqSetAddress && bm == usbReqTypeStandardToDevice {
		return nil
	}
	if breq == usbReqSetConfiguration && bm == usbReqTypeStandardToDevice {
		return nil
	}
	// CLEAR_FEATURE(ENDPOINT_HALT) is standard host pipe-reset hygiene, e.g.
	// usbaudio.sys clearing the speaker isochronous endpoint when a stream
	// stops. Emulated endpoints never halt (GET_STATUS always reports 0), so
	// there is no halted state to clear: ACK as a noop. Handling it here keeps
	// it from falling through to per-device handlers (and their warn logs).
	if breq == usbReqClearFeature && bm == 0x02 && wValue == 0x00 {
		return nil
	}
	if breq == usbReqGetConfiguration && bm == usbReqTypeStandardFromDevice {
		return []byte{0x01}
	}

	desc := dev.GetDescriptor()

	if breq == usbReqGetDescriptor && bm == usbReqTypeStandardFromDevice {
		dtype := uint8(wValue >> 8)
		dindex := uint8(wValue & 0xff)
		var data []byte
		switch dtype {
		case usbDescTypeDevice:
			data = desc.Bytes()
		case usbDescTypeConfiguration:
			data = s.buildConfigDescriptor(desc)
		case usbDescTypeString:
			if dindex == 0xEE && desc.MicrosoftOS10 != nil {
				data = desc.MicrosoftOS10.StringDescriptor()
			} else if s, ok := desc.Strings[dindex]; ok {
				data = usb.EncodeStringDescriptor(s)
			}
		}
		if len(data) == 0 {
			return nil
		}
		if int(wLength) < len(data) {
			return data[:wLength]
		}
		return data
	}

	if desc.MicrosoftOS10 != nil &&
		(bm == 0xC0 || bm == 0xC1) &&
		(breq == desc.MicrosoftOS10.EffectiveVendorCode() ||
			wIndex == 0x0004 || wIndex == 0x0005) {
		if data, ok := desc.MicrosoftOS10.ControlResponse(wValue, wIndex); ok {
			if int(wLength) < len(data) {
				return data[:wLength]
			}
			return data
		}
	}

	if breq == usbReqGetDescriptor && bm == usbReqTypeStandardToInterface {
		dtype := uint8(wValue >> 8)
		iface := uint8(wIndex & 0xff)
		var data []byte
		if ifaceConf, ok := desc.Interface(iface); ok {
			if ifaceConf.HID != nil {
				switch dtype {
				case usbDescTypeHID:
					d, err := ifaceConf.HID.DescriptorBytes()
					if err != nil {
						s.logger.Error("failed to build HID descriptor", "iface", iface, "error", err)
						return nil
					}
					data = []byte(d)
				case usbDescTypeHIDReport:
					d, err := ifaceConf.HID.ReportBytes()
					if err != nil {
						s.logger.Error("failed to build HID report descriptor", "iface", iface, "error", err)
						return nil
					}
					data = []byte(d)
				}
			}
			if len(data) == 0 {
				for _, cd := range ifaceConf.ClassDescriptors {
					if cd.DescriptorType == dtype {
						data = []byte(cd.Bytes())
						break
					}
				}
			}
		}
		if len(data) == 0 {
			return nil
		}
		if int(wLength) < len(data) {
			return data[:wLength]
		}
		return data
	}

	if cd, ok := dev.(usb.ControlDevice); ok {
		if resp, handled := cd.HandleControl(bm, breq, wValue, wIndex, wLength, out); handled {
			if resp == nil {
				return nil
			}
			if int(wLength) < len(resp) {
				return resp[:wLength]
			}
			return resp
		}
	}

	if iface := int(wIndex & usbIfaceIndexMask); iface >= 0 && iface < len(desc.Interfaces) {
		if desc.Interfaces[iface].Descriptor.BInterfaceClass == usbInterfaceClassHID {
			switch {
			case bm == hidReqTypeIn && breq == hidReqGetIdle:
				return []byte{0x00}
			case bm == hidReqTypeOut && breq == hidReqSetIdle:
				return nil
			case bm == hidReqTypeIn && breq == hidReqGetProtocol:
				return []byte{0x01}
			case bm == hidReqTypeOut && breq == hidReqSetProtocol:
				return nil
			case (bm == hidReqTypeIn || bm == hidReqTypeOut) && (breq == hidReqGetReport || breq == hidReqSetReport):
				return nil
			}
		}
	}

	if (bm & usbReqTypeMask) != usbReqTypeClass {
		s.logger.Debug("EP0 control unhandled", "bmRequestType", bm, "bRequest", breq, "wValue", wValue, "wIndex", wIndex, "wLength", wLength)
	}

	return nil
}

func (s *Server) buildConfigDescriptor(desc *usb.Descriptor) []byte {
	var b bytes.Buffer
	configValue := desc.Configuration.BConfigurationValue
	if configValue == 0 {
		configValue = usbConfigValueDefault
	}
	attrs := desc.Configuration.BMAttributes
	if attrs == 0 {
		attrs = usbConfigAttrBusPowered
	}
	maxPower := desc.Configuration.BMaxPower
	if maxPower == 0 {
		maxPower = usbConfigMaxPower100mA
	}
	h := usb.ConfigHeader{
		WTotalLength:        0, // to be patched
		BNumInterfaces:      desc.NumInterfaces(),
		BConfigurationValue: configValue,
		IConfiguration:      desc.Configuration.IConfiguration,
		BMAttributes:        attrs,
		BMaxPower:           maxPower,
	}
	h.Write(&b)
	for _, iface := range desc.Interfaces {
		for _, iad := range desc.Associations {
			if iad.BFirstInterface == iface.Descriptor.BInterfaceNumber && iface.Descriptor.BAlternateSetting == 0 {
				iad.Write(&b)
			}
		}
		iface.Descriptor.Write(&b)
		if iface.HID != nil {
			hd, err := iface.HID.DescriptorBytes()
			if err != nil {
				s.logger.Error("failed to build HID descriptor", "iface", iface.Descriptor.BInterfaceNumber, "error", err)
				// Stall/return minimal config descriptor.
				return nil
			}
			b.Write([]byte(hd))
		}
		for _, cd := range iface.ClassDescriptors {
			b.Write([]byte(cd.Bytes()))
		}
		for _, ep := range iface.Endpoints {
			ep.Write(&b)
			for _, cd := range ep.ClassDescriptors {
				b.Write([]byte(cd.Bytes()))
			}
		}
	}

	data := b.Bytes()
	binary.LittleEndian.PutUint16(data[2:4], uint16(len(data)))
	return data
}

func descriptorListInterfaces(desc *usb.Descriptor) []usb.InterfaceConfig {
	out := make([]usb.InterfaceConfig, 0, desc.NumInterfaces())
	seen := map[uint8]struct{}{}
	for _, iface := range desc.Interfaces {
		n := iface.Descriptor.BInterfaceNumber
		if _, ok := seen[n]; ok || iface.Descriptor.BAlternateSetting != 0 {
			continue
		}
		seen[n] = struct{}{}
		out = append(out, iface)
	}
	for _, iface := range desc.Interfaces {
		n := iface.Descriptor.BInterfaceNumber
		if _, ok := seen[n]; ok {
			continue
		}
		seen[n] = struct{}{}
		out = append(out, iface)
	}
	return out
}
