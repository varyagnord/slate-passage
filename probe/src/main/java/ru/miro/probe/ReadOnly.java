package ru.miro.probe;

import android.app.Instrumentation;
import android.content.*;
import android.os.*;
import com.multisoft.drivers.fiscalcore.*;
import java.util.concurrent.*;

public final class ReadOnly extends Instrumentation implements ServiceConnection {
    static final String PKG="com.multisoft.drivers.fiscalcore";
    final Bundle out=new Bundle();
    final CountDownLatch connected=new CountDownLatch(1);
    volatile IFiscalCore api;
    public void onCreate(Bundle args) { start(); }
    public void onServiceConnected(ComponentName n, IBinder b) {
        api=IFiscalCore.Stub.asInterface(b);
        connected.countDown();
    }
    public void onServiceDisconnected(ComponentName n) { api=null; }
    interface Query { Object read(IExceptionCallback cb) throws RemoteException; }
    static class Errors extends IExceptionCallback.Stub {
        volatile String error;
        public void HandleException(int code,String msg,int ext,String stack) {
            error="error "+code+"/"+ext;
        }
    }
    String get(String key, Query q) throws RemoteException {
        Errors errors=new Errors();
        String value=String.valueOf(q.read(errors));
        String result=errors.error==null?value:errors.error;
        out.putString(key,result);
        return result;
    }
    static String owner(String value) {
        if (value==null) return "unknown";
        String s=value.trim();
        if (s.equals("2900000310")) return "match";
        if (s.matches("[0-9]{12}")) return "12-digit";
        if (s.matches("[0-9]{10}")) return "other-10-digit";
        return "unknown";
    }
    public void onStart() {
        boolean bound=false;
        int code=0;
        try {
            Intent i=new Intent(PKG+".IFiscalCore").setClassName(PKG,"com.multisoft.fiscalcore");
            bound=getContext().bindService(i,this,Context.BIND_AUTO_CREATE);
            if(!bound || !connected.await(8,TimeUnit.SECONDS)) throw new IllegalStateException("offline");
            IFiscalCore a=api;
            String version=a.GetAidlVersion();
            out.putString("aidl",version);
            if(version==null || !(version.equals("1.39.195") || version.startsWith("1.39.195."))) throw new IllegalStateException();
            for(int j=0;j<20 && !a.IsReady();j++) SystemClock.sleep(300);
            if(!a.IsReady()) throw new IllegalStateException();
            get("module",a::GetFiscalModuleVersion);
            get("fnState",a::FNGetState);
            get("warnings",a::FNGetWarningFlags);
            get("currentDoc",a::FNGetCurrentDocType);
            get("shift",a::GetDayState);
            get("ofdQueue",a::OFDGetQueuedMessagesCount);
            get("expiry",a::FNGetLifetime);
            get("owner",cb -> owner(a.GetTaxId(cb)));
            String n=get("registrations",a::FNGetRegistrationsMade);
            if(n.matches("[1-9][0-9]?")) {
                int reg=Integer.parseInt(n);
                get("opMode",cb->a.FNGetOpModeByNum(reg,cb));
                get("registrationOwner",cb->owner(a.GetRegistrationParameter(reg,1018,cb)));
                get("websiteListed",cb->String.valueOf(a.GetRegistrationParameter(reg,1187,cb))
                        .toLowerCase(java.util.Locale.ROOT).contains("miropencart.ru"));
            }
            get("agent",a::GetAgentTag);
            get("fnFfd",a::FNGetFnFfdVersion);
            get("currentFfd",a::GetCurrentFfdVersion);
            get("kktFfd",a::GetKktFfdVersion);
            get("kktVersion",a::GetKktVersion);
            get("firmwareType",a::FNGetFirmwareType);
            get("fnVersion",a::FNGetSoftwareVersion);
            get("registrationsLeft",a::FNGetRegistrationsLeft);
            get("blocked",a::IsKktBlocked);
            String fd=get("lastFd",a::FNGetLastFDNumber);
            if (fd.matches("[1-9][0-9]{0,8}") && "0".equals(out.getString("currentDoc"))
                    && "0".equals(out.getString("shift")) && "match".equals(out.getString("owner"))) {
                Errors err=new Errors();
                a.QueryFiscalDocInfo(Integer.parseInt(fd),err);
                if (err.error!=null) throw new IllegalStateException();
                get("archiveType",a::FDI_GetDocType);
                get("ofdConfirmed",a::FDI_GetConfirmFromOFD);
                long sign=a.FDI_GetFiscalSign();
                get("archiveMatches",cb -> sign>0 && sign==a.FNGetLastFiscalSign(cb));
                if (!fd.equals(get("lastFdAfter",a::FNGetLastFDNumber))) throw new IllegalStateException();
            }
            for(String key: out.keySet()) {
                if(out.getString(key,"").startsWith("error ")) throw new IllegalStateException();
            }
            if (!"true".equals(out.getString("archiveMatches"))
                    || !"match".equals(out.getString("registrationOwner"))
                    || !"false".equals(out.getString("blocked"))
                    || !"0".equals(get("shiftAfter",a::GetDayState))
                    || !"0".equals(get("currentDocAfter",a::FNGetCurrentDocType)))
                throw new IllegalStateException();
            out.putString("check","read-only archive verified");
            code=-1;
        } catch(Exception e) { out.putString("stopped",e.getClass().getSimpleName()); }
        finally {
            if(bound) getContext().unbindService(this);
            finish(code,out);
        }
    }
}
