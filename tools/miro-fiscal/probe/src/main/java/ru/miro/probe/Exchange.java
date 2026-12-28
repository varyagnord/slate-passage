package ru.miro.probe;

import java.net.*;
import java.io.*;
import java.math.BigDecimal;
import java.nio.charset.StandardCharsets;
import org.json.*;

/** One authenticated device. Use only from a worker. No redirects, no request logging. */
final class Exchange {
    private boolean feeReady;
    private final URL endpoint;
    javax.net.ssl.SSLSocketFactory sockets;
    private final String secret;
    Exchange(String endpoint,String secret,boolean emulator)throws Exception{
        if(!"https://miropencart.ru/webhooks/mspos".equals(endpoint) &&
            !(emulator && "http://127.0.0.1:17861/webhooks/mspos".equals(endpoint)))
            throw new IllegalArgumentException();
        if(!secret.matches("[0-9a-f]{64}"))throw new IllegalArgumentException();
        this.endpoint=new URL(endpoint);this.secret=secret;
    }
    private JSONObject post(JSONObject body)throws Exception{
        HttpURLConnection conn=(HttpURLConnection)endpoint.openConnection(Proxy.NO_PROXY);
        try{
            if(conn instanceof javax.net.ssl.HttpsURLConnection){
                if(sockets==null)throw new SecurityException();
                ((javax.net.ssl.HttpsURLConnection)conn).setSSLSocketFactory(sockets);
            }
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(5000);
            conn.setReadTimeout(10000);
            conn.setUseCaches(false);
            conn.setRequestMethod("POST");
            conn.setRequestProperty("Authorization","Bearer "+secret);
            conn.setRequestProperty("Content-Type","application/json");
            conn.setRequestProperty("X-Miro-Subscriptions","1");
            conn.setRequestProperty("X-Miro-Exchange","1");
            conn.setRequestProperty("X-Miro-Fee-Return","1");
            conn.setRequestProperty("X-Miro-Npd-Offset","3");
            if(feeReady)conn.setRequestProperty("X-Miro-Npd-Fee","1");
            conn.setDoOutput(true);
            byte[] data=body.toString().getBytes(StandardCharsets.UTF_8);
            conn.setFixedLengthStreamingMode(data.length);
            try(OutputStream out=conn.getOutputStream()){out.write(data);}
            if(conn.getResponseCode()!=200)throw new IOException("Terminal unavailable");
            try(InputStream in=conn.getInputStream();ByteArrayOutputStream buf=new ByteArrayOutputStream()){
                byte[] block=new byte[2048];
                for(int n;(n=in.read(block))!=-1;){
                    if(buf.size()+n>32768)throw new IOException("Unexpected response");
                    buf.write(block,0,n);
                }
                return new JSONObject(buf.toString("UTF-8"));
            }
        }finally{conn.disconnect();}
    }
    boolean heartbeat(String fn,String rn,boolean open,int queue,boolean owned,boolean ready,boolean uncertain,int zone)throws Exception{
        JSONObject reply=post(new JSONObject().put("action","heartbeat").put("catalog",true).put("agent_sdk",true).put("registration",rn)
            .put("storage",fn).put("shift_open",open).put("ofd_queue",queue).put("zone",zone)
            .put("register_reserved",owned).put("ready",ready).put("unresolved",uncertain));
        feeReady=Boolean.TRUE.equals(reply.opt("npd_offset_v3"));
        return Boolean.TRUE.equals(reply.get("ready"));
    }
    private static void require(boolean valid){if(!valid)throw new IllegalArgumentException();}
    JSONObject pull()throws Exception{
        Object task=post(new JSONObject().put("action","pull")).get("task");
        if(task==JSONObject.NULL)return null;
        return (JSONObject)task;
    }
    static ReceiptEngine.Job decode(JSONObject data)throws Exception{
        if(FeeOffset.SOURCE.equals(data.get("source"))||FeeOffset.RETURN.equals(data.get("source")))return FeeOffset.decode(data);
        JSONObject r=data.getJSONObject("receipt");
        int count=r.getJSONArray("Items").length();
        boolean marketplace="mspos-exchange-v1".equals(data.getString("source"));
        boolean subscription=r.getJSONObject("amounts").has("advancePayment");
        if(marketplace)require(subscription && count==1);
        require(count>=1 && count<=12 && r.length()==8 && r.getJSONObject("amounts").length()==(subscription?2:1));
        ReceiptEngine.Line[] lines=new ReceiptEngine.Line[count];
        for(int i=0;i<count;i++)lines[i]=decodeLine(r,r.getJSONArray("Items").getJSONObject(i),subscription,marketplace);
        require(data.get("amount") instanceof Integer);
        int amount=data.getInt("amount");
        Object total=r.getJSONObject("amounts").get("electronic");
        if(subscription){
            Object advance=r.getJSONObject("amounts").get("advancePayment");
            require(advance instanceof Number && total instanceof Number);
            boolean offset=(lines[0].subject==4 || lines[0].subject==3) && lines[0].method==4;
            if(offset){
                require(count==1 && "Income".equals(data.getString("kind")) && new BigDecimal(total.toString()).signum()==0);
                total=advance;
            }else{
                require(new BigDecimal(advance.toString()).signum()==0);
                for(ReceiptEngine.Line l:lines)require((l.subject!=4 && l.subject!=3) || l.method==1);
            }
        }
        require(total instanceof Number && new BigDecimal(total.toString()).compareTo(BigDecimal.valueOf(amount,2))==0);
        String kind=data.getString("kind");
        require(kind.equals("Income") || kind.equals("IncomeReturn"));
        return new ReceiptEngine.Job(data.getString("source"),data.getString("id"),kind.equals("IncomeReturn"),
            amount,r.getString("email"),lines);
    }
    private static ReceiptEngine.Line decodeLine(JSONObject r,JSONObject item,boolean subscription,boolean marketplace)throws Exception{
        ReceiptEngine.Supplier supplier=null;
        if(item.has("AgentSign")){
            require(Integer.valueOf(64).equals(item.get("AgentSign")));
            JSONObject org=item.getJSONObject("PurveyorData");
            require(org.length()==3 && org.get("Name") instanceof String &&
                org.get("Inn") instanceof String && org.get("Phone") instanceof String);
            supplier=new ReceiptEngine.Supplier(org.getString("Name"),org.getString("Inn"),org.getString("Phone"));
        }
        int subject=item.getInt("object"),method=item.getInt("method");
        require(item.get("object") instanceof Integer && item.get("method") instanceof Integer);
        require(item.length()==(supplier==null?8:10) && item.get("vat")==JSONObject.NULL && (subject==4?"усл":"шт").equals(item.get("measurementUnit"))
            && Integer.valueOf(1).equals(item.get("quantity")) && (subscription || (method==4 && subject==9)) && Integer.valueOf(1).equals(r.get("taxationSystem"))
            && "miropencart.ru".equals(r.get("calculationPlace")) && Integer.valueOf(2).equals(r.get("russiaTimeZone"))
            && Boolean.TRUE.equals(r.get("isInternetPayment")) && Boolean.FALSE.equals(r.get("isBso")));
        require(item.get("price") instanceof Number && item.get("amount") instanceof Number);
        BigDecimal rub=new BigDecimal(item.get("amount").toString());
        require(rub.compareTo(new BigDecimal(item.get("price").toString()))==0);
        return new ReceiptEngine.Line(rub.movePointRight(2).longValueExact(),item.getString("label"),supplier,subject,method,subscription,marketplace);
    }
    void confirm(String id,JSONObject proof,boolean ofd)throws Exception{
        JSONObject response=post(new JSONObject().put("action","confirm").put("id",id).put("proof",proof).put("ofd",ofd));
        require(id.equals(response.get("id")) && Boolean.TRUE.equals(response.get("recorded")));
    }
}
