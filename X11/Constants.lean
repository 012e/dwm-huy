namespace X11

abbrev Window := UInt64
abbrev Atom := UInt64
abbrev Drawable := UInt64
abbrev GC := UInt64
abbrev Cursor := UInt64
abbrev KeySym := UInt64
abbrev Pixel := UInt64
abbrev Time := UInt64

def noneWin : Window := 0
def pointerRoot : Window := 1
def currentTime : Time := 0
def anyKey : UInt32 := 0
def anyButton : UInt32 := 0
def anyModifier : UInt32 := 0x8000

def ShiftMask : UInt32 := 0x1
def LockMask : UInt32 := 0x2
def ControlMask : UInt32 := 0x4
def Mod1Mask : UInt32 := 0x8
def Mod2Mask : UInt32 := 0x10
def Mod3Mask : UInt32 := 0x20
def Mod4Mask : UInt32 := 0x40
def Mod5Mask : UInt32 := 0x80

def Button1 : UInt32 := 1
def Button2 : UInt32 := 2
def Button3 : UInt32 := 3
def Button4 : UInt32 := 4
def Button5 : UInt32 := 5

def ButtonPressMask : UInt64 := 0x4
def ButtonReleaseMask : UInt64 := 0x8
def EnterWindowMask : UInt64 := 0x10
def LeaveWindowMask : UInt64 := 0x20
def PointerMotionMask : UInt64 := 0x40
def ExposureMask : UInt64 := 0x8000
def StructureNotifyMask : UInt64 := 0x20000
def ResizeRedirectMask : UInt64 := 0x40000
def SubstructureNotifyMask : UInt64 := 0x80000
def SubstructureRedirectMask : UInt64 := 0x100000
def FocusChangeMask : UInt64 := 0x200000
def PropertyChangeMask : UInt64 := 0x400000
def NoEventMask : UInt64 := 0x0

def buttonMask : UInt64 := ButtonPressMask ||| ButtonReleaseMask
def mouseMask : UInt64 := buttonMask ||| PointerMotionMask

def CWBackPixmap : UInt64 := (1 : UInt64) <<< 0
def CWBackPixel : UInt64 := (1 : UInt64) <<< 1
def CWOverrideRedirect : UInt64 := (1 : UInt64) <<< 9
def CWEventMask : UInt64 := (1 : UInt64) <<< 11
def CWCursor : UInt64 := (1 : UInt64) <<< 14

def KeyPress : UInt32 := 2
def ButtonPress : UInt32 := 4
def ButtonRelease : UInt32 := 5
def MotionNotify : UInt32 := 6
def EnterNotify : UInt32 := 7
def FocusIn : UInt32 := 9
def Expose : UInt32 := 12
def DestroyNotify : UInt32 := 17
def UnmapNotify : UInt32 := 18
def MapRequest : UInt32 := 20
def ConfigureNotify : UInt32 := 22
def ConfigureRequest : UInt32 := 23
def ResizeRequest : UInt32 := 25
def PropertyNotify : UInt32 := 28
def ClientMessage : UInt32 := 33
def MappingNotify : UInt32 := 34

def CWX : UInt32 := 0x1
def CWY : UInt32 := 0x2
def CWWidth : UInt32 := 0x4
def CWHeight : UInt32 := 0x8
def CWBorderWidth : UInt32 := 0x10
def CWSibling : UInt32 := 0x20
def CWStackMode : UInt32 := 0x40

def Above : UInt32 := 0
def Below : UInt32 := 1

def Complex : UInt32 := 0
def Nonconvex : UInt32 := 1
def Convex : UInt32 := 2

def NotifyNormal : Int := 0
def NotifyInferior : Int := 2
def MappingModifier : Int := 0
def MappingKeyboard : Int := 1
def PropertyDelete : Int := 1

def WithdrawnState : Int := 0
def NormalState : Int := 1
def IconicState : Int := 3
def IsViewable : Int := 2

def XA_ATOM : Atom := 4
def XA_CARDINAL : Atom := 6
def XA_WINDOW : Atom := 33
def XA_WM_HINTS : Atom := 35
def XA_WM_NAME : Atom := 39
def XA_WM_NORMAL_HINTS : Atom := 40
def XA_WM_TRANSIENT_FOR : Atom := 68

def XC_fleur : UInt32 := 52
def XC_left_ptr : UInt32 := 68
def XC_sizing : UInt32 := 120

def XK_space : KeySym := 0x20
def XK_comma : KeySym := 0x2c
def XK_period : KeySym := 0x2e
def XK_0 : KeySym := 0x30
def XK_1 : KeySym := 0x31
def XK_2 : KeySym := 0x32
def XK_3 : KeySym := 0x33
def XK_4 : KeySym := 0x34
def XK_5 : KeySym := 0x35
def XK_6 : KeySym := 0x36
def XK_7 : KeySym := 0x37
def XK_8 : KeySym := 0x38
def XK_9 : KeySym := 0x39
def XK_backslash : KeySym := 0x5c
def XK_grave : KeySym := 0x60
def XK_a : KeySym := 0x61
def XK_d : KeySym := 0x64
def XK_e : KeySym := 0x65
def XK_f : KeySym := 0x66
def XK_h : KeySym := 0x68
def XK_i : KeySym := 0x69
def XK_j : KeySym := 0x6a
def XK_k : KeySym := 0x6b
def XK_l : KeySym := 0x6c
def XK_m : KeySym := 0x6d
def XK_p : KeySym := 0x70
def XK_q : KeySym := 0x71
def XK_r : KeySym := 0x72
def XK_s : KeySym := 0x73
def XK_t : KeySym := 0x74
def XK_v : KeySym := 0x76
def XK_Tab : KeySym := 0xff09
def XK_Return : KeySym := 0xff0d
def XK_Escape : KeySym := 0xff1b
def XK_Print : KeySym := 0xff61
def XK_Num_Lock : KeySym := 0xff7f

def XF86XK_MonBrightnessUp : KeySym := 0x1008ff02
def XF86XK_MonBrightnessDown : KeySym := 0x1008ff03
def XF86XK_AudioLowerVolume : KeySym := 0x1008ff11
def XF86XK_AudioMute : KeySym := 0x1008ff12
def XF86XK_AudioRaiseVolume : KeySym := 0x1008ff13

def SYSTEM_TRAY_REQUEST_DOCK : UInt64 := 0
def XEMBED_EMBEDDED_NOTIFY : UInt64 := 0
def XEMBED_WINDOW_ACTIVATE : UInt64 := 1
def XEMBED_WINDOW_DEACTIVATE : UInt64 := 2
def XEMBED_FOCUS_IN : UInt64 := 4
def XEMBED_MODALITY_ON : UInt64 := 10
def XEMBED_MAPPED : UInt64 := 1
def XEMBED_EMBEDDED_VERSION : UInt64 := 0

def PMinSize : UInt32 := (1 : UInt32) <<< 4
def PMaxSize : UInt32 := (1 : UInt32) <<< 5
def PResizeInc : UInt32 := (1 : UInt32) <<< 6
def PAspect : UInt32 := (1 : UInt32) <<< 7
def PBaseSize : UInt32 := (1 : UInt32) <<< 8

def InputHint : UInt64 := (1 : UInt64) <<< 0
def XUrgencyHint : UInt64 := (1 : UInt64) <<< 8

end X11
