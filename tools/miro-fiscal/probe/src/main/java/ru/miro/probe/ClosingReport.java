package ru.miro.probe;

import com.multisoft.drivers.fiscalcore.IFiscalCore;
import org.json.*;

final class ClosingReport {
    static volatile String status="pending";
    static String read(IFiscalCore core,String expected)throws Exception{
        FiscalReader.Errors e=new FiscalReader.Errors();
        status="reading";
        int fd=core.FNGetLastFDNumber(e);
        if(fd<1 || core.GetDayState(e)!=0 || core.FNGetCurrentDocType(e)!=0 || e.error!=null)return null;
        core.QueryFiscalDocInfo(fd,e);
        long fp=core.FDI_GetFiscalSign();
        status="type "+core.FDI_GetDocType(e);
        if(fp<=0 || core.FDI_GetDocType(e)!=5 || !core.FDI_GetConfirmFromOFD(e) || e.error!=null)return null;
        String data=core.FDI_GetDocJSON();
        status="archive";
        if(fp!=core.FDI_GetFiscalSign() || fp!=core.FNGetLastFiscalSign(e) ||
            fd!=core.FNGetLastFDNumber(e) || core.GetDayState(e)!=0 || e.error!=null)return null;
        status="parse";
        return parse(new JSONArray(data),expected,true);
    }
    static String parse(JSONArray fields,String expected)throws JSONException{
        return parse(fields,expected,false);
    }
    static String parse(JSONArray fields,String expected,boolean allowPreview)throws JSONException{
        if(!Dashboard.validInn(expected))return null;
        if(fields.length()==1 && fields.getJSONObject(0).optInt("Tag")==5)
            fields=fields.getJSONObject(0).getJSONArray("Val");
        String name=null,inn=null;
        for(int i=0;i<fields.length();i++){
            JSONObject field=fields.getJSONObject(i);
            switch(field.getInt("Tag")){
                case 1021:if(name!=null)return null;name=field.getString("Val").trim();break;
                case 1203:if(inn!=null)return null;inn=field.getString("Val").trim();break;
                default:break;
            }
        }
        status="name="+(name!=null)+" inn="+(inn!=null)+" match="+expected.equals(inn);
        if((!expected.equals(inn) && !(allowPreview && inn==null)) || name==null || !name.matches("[А-Яа-яЁё .-]{4,60}")
            || !name.matches(".*[А-Яа-яЁё]{2}.*"))return null;
        return name;
    }
}
