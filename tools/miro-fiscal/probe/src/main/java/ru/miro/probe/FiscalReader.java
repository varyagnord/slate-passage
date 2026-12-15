package ru.miro.probe;

import android.app.Instrumentation;
import android.content.*;
import android.os.*;
import com.multisoft.drivers.fiscalcore.*;
import java.util.concurrent.*;

final class FiscalReader implements ServiceConnection {
    static final String PKG="com.multisoft.drivers.fiscalcore";
    final Bundle out=new Bundle();
    final CountDownLatch connected=new CountDownLatch(1);
    volatile IFiscalCore api;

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
    private static int digits(String number) {
        String s=String.valueOf(number).trim();
        return s.matches("[0-9]+") && !s.matches("0+") ? s.length() : 0;
    }
    static String owner(String value) {
        if (value==null) return "unknown";
        String s=value.trim();
        if (s.equals("2900000310")) return "match";
        if (s.matches("[0-9]{12}")) return "12-digit";
        if (s.matches("[0-9]{10}")) return "other-10-digit";
        return "unknown";
    }
    private static void verifyDriver(Context context) throws Exception {
        android.content.pm.Signature[] signatures=context.getPackageManager()
            .getPackageInfo(PKG,android.content.pm.PackageManager.GET_SIGNATURES).signatures;
        if(signatures==null || signatures.length!=1) throw new SecurityException();
        byte[] digest=java.security.MessageDigest.getInstance("SHA-256").digest(signatures[0].toByteArray());
        if(!new java.math.BigInteger(1,digest).toString(16).equals(
                "1bc67a2ebdbe1c5965ccbfedfeaae422c4af84079f74a923a9708ce8ea9dca78"))
            throw new SecurityException();
    }
    Bundle read(Context context) {
        boolean bound=false;

        try {
            verifyDriver(context);
            Intent i=new Intent(PKG+".IFiscalCore").setClassName(PKG,"com.multisoft.fiscalcore");
            bound=context.bindService(i,this,Context.BIND_AUTO_CREATE);
            if(!bound || !connected.await(8,TimeUnit.SECONDS)) throw new IllegalStateException("offline");
            IFiscalCore a=api;
            String version=a.GetAidlVersion();
            out.putString("aidl",version);
            if(version==null || !(version.equals("1.39.195") || version.startsWith("1.39.195."))) throw new IllegalStateException();
            for(int j=0;j<20 && !a.IsReady();j++) SystemClock.sleep(300);
            if(!a.IsReady()) throw new IllegalStateException();
            String shift=get("shiftBefore",a::GetDayState);
            if (!shift.matches("[01]")
                    || !"0".equals(get("docBefore",a::FNGetCurrentDocType)))
                throw new IllegalStateException();
            get("module",a::GetFiscalModuleVersion);
            get("fnState",a::FNGetState);
            get("warnings",a::FNGetWarningFlags);
            get("currentDoc",a::FNGetCurrentDocType);
            get("shift",a::GetDayState);
            get("zone",a::GetTimeZone);
            get("day",a::GetDayNumber);
            if ("1".equals(shift)) {
                get("since",a::GetDayOpenDateTime);
                get("receipts",a::GetDayLastReceiptNumber);
            }
            get("cashierInn",cb->digits(a.GetCashierTaxId(cb))==12);
            get("cashierName",cb->{
                String name=a.GetUserName(cb);
                return name!=null && !name.trim().isEmpty();
            });
            get("connection",a::OFDGetConnectionStatus);
            String count=get("ofdQueue",a::OFDGetQueuedMessagesCount);
            if(count.matches("[1-9][0-9]*")){
                get("firstQueued",a::OFDGetFirstQueuedDocNumber);
                get("unsentTime",a::OFDGetLastNotSentDocTime);
            }
            get("expiry",a::FNGetLifetime);
            get("owner",cb -> owner(a.GetTaxId(cb)));
            String n=get("registrations",a::FNGetRegistrationsMade);
            if(n.matches("[1-9][0-9]?")) {
                int reg=Integer.parseInt(n);
                get("sno",a::GetTaxation);
                get("regSno",cb->a.FNGetRegTaxSystemByNum(reg,cb));
                get("company",a::GetOrgName);
                get("address",a::GetOrgAddress);
                get("place",a::GetPhysicalAddress);
                get("ofd",a::GetOfdName);
                get("sender",cb->android.util.Patterns.EMAIL_ADDRESS.matcher(String.valueOf(a.GetSenderEmail(cb)).trim()).matches());
                get("regNo",cb->digits(a.GetRegNum(cb)));
                get("serial",cb->digits(a.GetSerial(cb)));
                get("fnNo",cb->digits(a.FNGetNumber(cb)));
                for(int tag:new int[]{1048,1009,1187,1062}) get("tag"+tag,cb->a.GetRegistrationParameter(reg,tag,cb));
                get("opMode",cb->a.FNGetOpModeByNum(reg,cb));
                get("registrationOwner",cb->owner(a.GetRegistrationParameter(reg,1018,cb)));

            }
            if(!shift.equals(out.getString("shift")) || !"0".equals(out.getString("currentDoc")))
                throw new IllegalStateException();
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
                    && shift.equals(out.getString("shift")) && "match".equals(out.getString("owner"))) {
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
                    || !shift.equals(get("shiftAfter",a::GetDayState))
                    || !"0".equals(get("currentDocAfter",a::FNGetCurrentDocType)))
                throw new IllegalStateException();
            out.putString("check","read-only archive verified");

        } catch(Exception e) { out.putString("stopped",e.getClass().getSimpleName()); }
        finally {
            if(bound) context.unbindService(this);
        }
        return out;
    }
}
