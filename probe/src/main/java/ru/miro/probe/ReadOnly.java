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
            bound=getContext().bindService(i,this,0);
            if(!bound || !connected.await(8,TimeUnit.SECONDS)) throw new IllegalStateException("offline");
            IFiscalCore a=api;
            String version=a.GetAidlVersion();
            out.putString("aidl",version);
            if(version==null || !version.startsWith("1.") || !a.IsReady()) throw new IllegalStateException();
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
            get("lastFd",a::FNGetLastFDNumber);
            code=-1;
        } catch(Exception e) { out.putString("stopped",e.getClass().getSimpleName()); }
        finally {
            if(bound) getContext().unbindService(this);
            finish(code,out);
        }
    }
}
