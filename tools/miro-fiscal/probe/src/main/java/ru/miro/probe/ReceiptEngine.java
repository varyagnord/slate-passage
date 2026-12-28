package ru.miro.probe;

import java.math.BigDecimal;
import java.util.regex.Pattern;

/** Position-level licence attribution. Server must allocate one permanent fiscal source before payment. */
final class ReceiptEngine {
    interface Port extends Shift.Core {
        void invoke(String method, Object... args) throws Exception;
        String total() throws Exception;
        boolean ready() throws Exception;
        long sign() throws Exception;
    }
    interface Store extends Shift.Journal {
        boolean reserve(String operation,long previous) throws Exception;
        void complete(String operation,long number,long sign) throws Exception;
        boolean unresolved();
    }
    static final Pattern CONTACT=Pattern.compile("[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+[.][A-Za-z]{2,}");
    static final class Supplier {
        final String name,inn,phone;
        Supplier(String name,String inn,String phone){
            if(name.trim().isEmpty() || !name.matches("[ -~А-Яа-яЁё№«»–—]{1,96}") ||
               !phone.matches("[+]7[0-9]{10}") || !valid(inn)) throw new IllegalArgumentException();
            this.name=name;this.inn=inn;this.phone=phone;
        }
        static boolean valid(String inn){
            if(inn.length()==12)return Dashboard.validInn(inn);
            if(!inn.matches("[0-9]{10}") || "2900000310".equals(inn) || inn.matches("0+"))return false;
            int[] weight={2,4,10,3,5,9,4,6,8};
            int sum=0;
            for(int i=0;i<9;i++)sum+=weight[i]*(inn.charAt(i)-'0');
            return sum%11%10==inn.charAt(9)-'0';
        }
        void apply(Port driver)throws Exception{
            driver.invoke("SetTagAttribute",1222,"64");
            driver.invoke("SetTagAttribute",1226,inn);
            driver.invoke("SetSTLVTagAttribute",1224,new int[]{1171,1225},new String[]{phone,name});
        }
    }
    static final class Line {
        final Supplier supplier;
        final long amount;
        final String title;
        final int subject,method;
        Line(long amount,String title,Supplier supplier){
            this(amount,title,supplier,9,4,false);
        }
        Line(long amount,String title,Supplier supplier,int subject,int method,boolean subscription){
            this(amount,title,supplier,subject,method,subscription,false);
        }
        final boolean market;
        Line(long amount,String title,Supplier supplier,int subject,int method,boolean subscription,boolean market){
            this.market=market;
            this.subject=subject; this.method=method;
            if(market){
                if(!subscription || supplier==null || (subject!=3 && subject!=4) || (method!=1 && method!=4)
                    || amount<=0 || amount>100000000 || !title.matches("[ -~А-Яа-яЁё№«»–—]{3,128}") || title.trim().isEmpty())
                    throw new IllegalArgumentException();
            }else if(subject==11){
                if(subscription || supplier!=null || method!=4 || amount<=0 || amount>100000000 ||
                   !title.matches("Агентское вознаграждение по заказу [a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}"))
                    throw new IllegalArgumentException();
            }else if(subscription){
                if(amount<=0 || amount>100000000 || title.length()>128 || !title.matches("[^\\p{Cntrl}]+") ||
                   !(subject==9 && method==4 && (title.startsWith("Право использования ПО ") || title.startsWith("Права на обновления ПО "))
                    || subject==4 && (method==1 || method==4) && title.startsWith("Техническая поддержка ")))
                    throw new IllegalArgumentException();
            }else
            if(amount<=0 || amount>100000000 || title.length()>128 ||
                !title.matches("Право использования модуля «[ -~А-Яа-яЁё№–—]+»") ||
                title.substring(title.indexOf('«')+1,title.length()-1).trim().isEmpty())
                throw new IllegalArgumentException();
            this.amount=amount;
            this.title=title.replace('«','"').replace('»','"');
            this.supplier=supplier;
        }
    }
    // Only for locally validated correction plans. Exchange rejects unsolicited correction jobs.
    static final class Correction {
        final String date,number,priorSign;
        final boolean prescribed;
        Correction(boolean prescribed,String date,String number,String priorSign) {
            java.text.SimpleDateFormat fmt=new java.text.SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'",java.util.Locale.ROOT);
            fmt.setLenient(false);
            fmt.setTimeZone(java.util.TimeZone.getTimeZone("UTC"));
            java.util.Date parsed=fmt.parse(date,new java.text.ParsePosition(0));
            if(parsed==null || !fmt.format(parsed).equals(date) || parsed.getTime()>System.currentTimeMillis()
                || !number.matches("[A-Za-zА-Яа-яЁё0-9./-]{1,16}") || !priorSign.matches("[0-9]{0,10}"))
                throw new IllegalArgumentException();
            this.prescribed=prescribed;this.date=date;this.number=number;this.priorSign=priorSign;
        }
    }
    static final class Job {
        final Correction correction;
        final java.util.List<Line> lines;
        final String operation,email;
        final boolean refund,commission;
        final long amount;
        Job(String source,String id,boolean refund,long amount,String title,String email){
            this(source,id,refund,amount,title,email,null);
        }
        Job(String source,String id,boolean refund,long amount,String title,String email,Supplier supplier){
            this(source,id,refund,amount,email,new Line[]{new Line(amount,title,supplier)});
        }
        Job(String source,String id,boolean refund,long amount,String email,Line[] items){
            this(source,id,refund,amount,email,items,null);
        }
        Job(String source,String id,boolean refund,long amount,String email,Line[] items,Correction correction){
            this.correction=correction;
            commission=FeeOffset.SOURCE.equals(source)||FeeOffset.RETURN.equals(source);
            if(commission && (refund!=FeeOffset.RETURN.equals(source) || correction!=null || items.length!=1 ||
                !id.matches("[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}")))throw new IllegalArgumentException();
            boolean exchange="mspos-exchange-v1".equals(source);
            if(exchange && (correction!=null || items.length!=1 || !id.matches("[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}")))throw new IllegalArgumentException();
            if((!commission && !exchange && !"mspos".equals(source)) || !id.matches("[a-zA-Z0-9_:-]{1,96}") ||
                items.length<1 || items.length>12 || amount<=0 || amount>(commission?240000000:100000000) ||
                email.length()>64 || !CONTACT.matcher(email).matches()) throw new IllegalArgumentException();
            lines=java.util.Collections.unmodifiableList(java.util.Arrays.asList(items.clone()));
            long sum=0;
            for(Line line:lines){
                if(line.market!=exchange || (line.subject==11)!=commission)throw new IllegalArgumentException();
                sum+=line.amount;
            }
            if(sum!=amount)throw new IllegalArgumentException();
            this.operation=id;
            this.refund=refund;
            this.amount=amount;
            this.email=email;
        }
    }

    // Only the scheduler calls this, including on idle ticks and immediately before every receipt.
    static synchronized Shift.Action tick(Port driver,Store store,boolean exclusive,long ageMs,
            Job job,boolean paper) throws Exception {
        Shift.Action act=Shift.decide(exclusive,driver.open(),ageMs,job!=null,
                !driver.idle(),driver.ready(),store.unresolved());
        String pending=store.pending();
        if(pending!=null){
            if(!exclusive || store.unresolved())return Shift.Action.REVIEW;
            Shift.Action prior=Shift.Action.valueOf(pending.split("/")[0]);
            return Shift.change(prior,driver,store)?Shift.Action.WAIT:Shift.Action.REVIEW;
        }
        if(act==Shift.Action.OPEN || act==Shift.Action.CLOSE)
            return Shift.change(act,driver,store)?act:Shift.Action.REVIEW;
        if(act!=Shift.Action.ACCEPT || job==null)return act;
        long last=driver.last();
        if(last<=0 || !store.reserve(job.operation,last))return Shift.Action.REVIEW;
        if(!driver.idle() || !driver.open() || !driver.ready() || last!=driver.last())
            return Shift.Action.REVIEW;
        String rub=BigDecimal.valueOf(job.amount,2).toPlainString();
        driver.invoke("SetTaxationUsing",2);
        // true is a no-op in FiscalCore. Never continue after an uncertain command.
        if(!paper)driver.invoke("ForcePrintForm",false);
        Correction correction=job.correction;
        driver.invoke("OpenRec",correction==null?(job.refund?3:1):(job.refund?23:21));
        if(correction!=null && !correction.priorSign.isEmpty())
            driver.invoke("SetTagAttribute",1192,correction.priorSign);
        driver.invoke("SetTagAttribute",1125,"1");
        driver.invoke("SetTagAttribute",1187,"miropencart.ru");
        for(Line line:job.lines){
            driver.invoke("SetItemTaxes",5);
            driver.invoke("SetTagAttribute",1212,Integer.toString(line.subject));
            driver.invoke("SetTagAttribute",1214,Integer.toString(line.method));
            if(line.supplier!=null)line.supplier.apply(driver);
            driver.invoke("PrintRecItem","1",BigDecimal.valueOf(line.amount,2).toPlainString(),line.title,"");
        }
        if(correction!=null)
            driver.invoke("AddCorrectionRecItem1_1",correction.prescribed?1:0,correction.date,correction.number);
        driver.invoke("SendClientAddress",job.email);
        driver.invoke("PrintRecTotal");
        if(new BigDecimal(driver.total()).compareTo(new BigDecimal(rub))!=0)
            return Shift.Action.REVIEW;
        boolean offset=job.lines.size()==1 && (job.lines.get(0).subject==4 || job.lines.get(0).subject==3) && job.lines.get(0).method==4;
        // FiscalCore PayType.Tare = 4 (FFD 1217), Voucher = 3 (FFD 1215).
        if(job.commission)driver.invoke("PrintRecItemPay",4,rub,"ВСТРЕЧНОЕ ПРЕДОСТАВЛЕНИЕ");
        else driver.invoke("PrintRecItemPay",offset?3:1,rub,offset?"ЗАЧЁТ АВАНСА":"БЕЗНАЛИЧНЫМИ");
        driver.invoke("CloseRec");
        if(!driver.idle() || driver.last()!=last+1 || driver.documentType()!=(correction==null?3:0x1f))
            return Shift.Action.REVIEW;
        long sign=driver.sign();
        if(sign<=0 || driver.last()!=last+1)return Shift.Action.REVIEW;
        store.complete(job.operation,last+1,sign);
        return act;
    }
}
