package ru.miro.probe;

import com.multisoft.drivers.fiscalcore.IFiscalCore;
import java.util.TimeZone;

/** Use only on a verified and leased register. No arbitrary Binder dispatch. */
final class Driver implements ReceiptEngine.Port {
    private final IFiscalCore core;
    private final boolean reports;
    private final String cashier,inn,fn,rn;
    private final FiscalReader.Errors errors=new FiscalReader.Errors();
    Driver(IFiscalCore core,String cashier,String inn,String fn,String rn){
        this(core,cashier,inn,fn,rn,true);
    }
    Driver(IFiscalCore core,String cashier,String inn,String fn,String rn,boolean printReports){
        this.reports=printReports;
        if(!cashier.matches("[А-Яа-яЁё .-]{4,60}") || !inn.matches("[0-9]{12}")
                || !fn.matches("[0-9]{16}") || !rn.matches("[0-9]{16}"))
            throw new IllegalArgumentException();
        this.core=core;this.cashier=cashier;this.inn=inn;this.fn=fn;this.rn=rn;
    }
    private void verify(){if(errors.error!=null)throw new IllegalStateException("Driver failed");}
    private void identify() throws Exception{
        core.SetCashierTaxId(inn,errors); verify();
        core.SetUserName(cashier,errors); verify();
        if(!inn.equals(core.GetCashierTaxId(errors)) || !cashier.equals(core.GetUserName(errors)))
            throw new IllegalStateException();
        verify();
    }
    private boolean identity()throws Exception{
        boolean ok=core.IsReady() && "1.39.195".equals(core.GetAidlVersion())
            && !core.IsKktBlocked(errors) && core.GetTimeZone(errors)==2
            && "Europe/Moscow".equals(TimeZone.getDefault().getID())
            && "2900000310".equals(core.GetTaxId(errors).trim())
            && fn.equals(core.FNGetNumber(errors).trim()) && rn.equals(core.GetRegNum(errors).trim())
            && core.GetTaxation(errors)==2 && core.GetCurrentFfdVersion(errors)==3
            && core.FNGetState(errors)==3;
        verify();return ok;
    }
    public boolean ready()throws Exception{
        boolean ok=identity() && core.FNGetWarningFlags(errors)==0
            && core.OFDGetQueuedMessagesCount(errors)==0
            && ReceiptEngine.CONTACT.matcher(core.GetSenderEmail(errors)).matches();
        verify();return ok;
    }
    int queued()throws Exception{int n=core.OFDGetQueuedMessagesCount(errors);verify();return n;}
    int zone()throws Exception{int n=core.GetTimeZone(errors);verify();return n;}
    String opening()throws Exception{String value=core.GetDayOpenDateTime(errors);verify();return value;}
    String issued(int fd,long fp)throws Exception{
        if(!idle())throw new IllegalStateException();
        core.QueryFiscalDocInfo(fd,errors);verify();
        if(core.FDI_GetDocType(errors)!=3 || core.FDI_GetFiscalSign()!=fp)throw new IllegalStateException();
        verify();return core.FDI_GetDate();
    }
    public boolean idle()throws Exception{
        boolean result=core.FNGetCurrentDocType(errors)==0;verify();return result;
    }
    public boolean open()throws Exception{
        int state=core.GetDayState(errors);verify();
        if(state!=0 && state!=1)throw new IllegalStateException();
        return state==1;
    }
    public long last()throws Exception{
        int number=core.FNGetLastFDNumber(errors);verify();return number;
    }
    public void change(boolean open)throws Exception{
        if(!(open?ready():identity()) || !idle() || open()==open)throw new IllegalStateException();
        identify();
        if(!reports){core.ForcePrintForm(false,errors);verify();}
        if(open)core.OpenDay(cashier,errors);else core.CloseDay(cashier,errors);
        verify();
    }
    public int documentType()throws Exception{
        core.QueryFiscalDocInfo((int)last(),errors);verify();
        int doc=core.FDI_GetDocType(errors);verify();sign();return doc;
    }
    public long sign()throws Exception{
        long sign=core.FDI_GetFiscalSign();
        if(sign<=0 || sign!=core.FNGetLastFiscalSign(errors))throw new IllegalStateException();
        verify();return sign;
    }
    boolean confirmedClose(long fd)throws Exception{
        if(fd<1 || fd>Integer.MAX_VALUE || !idle() || open())return false;
        core.QueryFiscalDocInfo((int)fd,errors);verify();
        boolean ok=core.FDI_GetDocType(errors)==5 && core.FDI_GetConfirmFromOFD(errors)
            && sign()>0 && last()==fd;
        verify();return ok;
    }
    boolean confirmed(int fd,long fp)throws Exception{
        if(!idle())return false;
        core.QueryFiscalDocInfo(fd,errors);verify();
        boolean ok=core.FDI_GetDocType(errors)==3 && core.FDI_GetFiscalSign()==fp && core.FDI_GetConfirmFromOFD(errors);
        verify();return ok;
    }
    public String total()throws Exception{
        String value=core.GetRecTotal(errors);verify();return value;
    }
    public void invoke(String method,Object... v)throws Exception{
        verify();
        switch(method){
        case "SetTaxationUsing": identify();core.SetTaxationUsing((int)v[0],errors);break;
        case "ForcePrintForm": core.ForcePrintForm((boolean)v[0],errors);break;
        case "AddCorrectionRecItem1_1": core.AddCorrectionRecItem1_1((int)v[0],(String)v[1],(String)v[2],errors);break;
        case "OpenRec": core.OpenRec((int)v[0],errors);break;
        case "SetSTLVTagAttribute": core.SetSTLVTagAttribute((int)v[0],(int[])v[1],(String[])v[2],errors);break;
        case "SetTagAttribute": core.SetTagAttribute((int)v[0],(String)v[1],errors);break;
        case "SetItemTaxes": core.SetItemTaxes((int)v[0],errors);break;
        case "PrintRecItem": core.PrintRecItem((String)v[0],(String)v[1],(String)v[2],(String)v[3],errors);break;
        case "SendClientAddress": core.SendClientAddress((String)v[0],errors);break;
        case "PrintRecTotal": core.PrintRecTotal(errors);break;
        case "PrintRecItemPay": core.PrintRecItemPay((int)v[0],(String)v[1],(String)v[2],errors);break;
        case "CloseRec": core.CloseRec(errors);break;
        default:throw new IllegalArgumentException();
        }
        verify();
    }
}
