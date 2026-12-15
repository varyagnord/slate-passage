package ru.miro.probe;

import android.app.Activity;
import android.graphics.drawable.GradientDrawable;
import android.os.*;
import android.view.*;
import android.widget.*;
import java.util.concurrent.*;
import java.io.*;
import org.json.JSONObject;

public final class Dashboard extends Activity {
    private static final int INK=0xff162645, BLUE=0xff2649ba, OK=0xff08624d, ALERT=0xff95361c;
    private static final ExecutorService IO=Executors.newSingleThreadExecutor();
    private LinearLayout list;
    private Button refresh;
    private final Handler timer=new Handler(Looper.getMainLooper());
    private int generation;

    private int dp(int n){return Math.round(n*getResources().getDisplayMetrics().density);}
    private void card(String title,String detail,int color){
        LinearLayout group=new LinearLayout(this);
        group.setOrientation(LinearLayout.VERTICAL);
        group.setPadding(dp(16),dp(13),dp(16),dp(13));
        GradientDrawable bg=new GradientDrawable();
        bg.setColor(color==ALERT?0xffffede4:0xffffffff);
        bg.setCornerRadius(dp(14));
        group.setBackground(bg);
        for(int i=0;i<2;i++){
            TextView t=new TextView(this);
            t.setText(i==0?title:detail);
            t.setTextSize(i==0?18:15);
            t.setTextColor(i==0?color:INK);
            if(i==0)t.setTypeface(null,android.graphics.Typeface.BOLD);
            else t.setPadding(0,dp(5),0,0);
            group.addView(t);
        }
        LinearLayout.LayoutParams lp=new LinearLayout.LayoutParams(-1,-2);
        lp.bottomMargin=dp(10);
        list.addView(group,lp);
    }
    public void onCreate(Bundle state){
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        getWindow().setStatusBarColor(INK);
        LinearLayout root=new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp(14),dp(14),dp(14),dp(10));
        root.setBackgroundColor(0xffeff3fa);
        TextView header=new TextView(this);
        header.setText(R.string.title);
        header.setTextColor(INK);
        header.setTextSize(20);
        header.setTypeface(null,android.graphics.Typeface.BOLD);
        header.setPadding(dp(4),0,0,dp(14));
        root.addView(header);
        ScrollView scroll=new ScrollView(this);
        list=new LinearLayout(this);
        list.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(list);
        root.addView(scroll,new LinearLayout.LayoutParams(-1,0,1));
        refresh=new Button(this);
        refresh.setText(R.string.refresh);
        refresh.setTextColor(0xffffffff);
        refresh.setAllCaps(false);
        refresh.setBackgroundColor(BLUE);
        refresh.setOnClickListener(v->{scroll.scrollTo(0,0);refresh();});
        root.addView(refresh,new LinearLayout.LayoutParams(-1,dp(52)));
        setContentView(root);
        refresh();
    }
    private void refresh(){
        list.removeAllViews();
        card("Только чтение","Сверяем регистрацию и последний документ. Чек не создаётся.",BLUE);
        refresh.setEnabled(false);
        int n=++generation;
        timer.postDelayed(()->{
            if(n!=generation)return;
            card("Нет ответа драйвера","Проверка задерживается. Дождитесь ответа перед повтором.",ALERT);
        },30000);
        IO.execute(()->{
            Bundle b=new FiscalReader().read(getApplicationContext());
            runOnUiThread(()->{
                if(n!=generation || isDestroyed())return;
                timer.removeCallbacksAndMessages(null);
                list.removeAllViews();
                render(b);
                refresh.setEnabled(true);
            });
        });
    }
    @Override protected void onDestroy(){
        generation++;
        timer.removeCallbacksAndMessages(null);
        super.onDestroy();
    }
    private void render(Bundle b){
        card("Ручная работа в 1С","Мир OpenCart только читает данные. Смена и чеки остаются под управлением кассира.",BLUE);
        if(!b.containsKey("check")){
            card("Проверка не завершена","Проверьте FiscalCore и состояние смены. Смена и открытый чек останутся без изменений.",ALERT);
        }else{
            boolean ok="true".equals(b.getString("ofdConfirmed")) && "0".equals(b.getString("ofdQueue"))
                && "0".equals(b.getString("warnings")) && "3".equals(b.getString("fnState"));
            boolean opened="1".equals(b.getString("shift"));
            card("Смена № "+b.getString("day")+(opened?" открыта":" закрыта"),
                opened?"Открытие (UTC) "+b.getString("since")+"\nПоследний чек № "+b.getString("receipts"):
                "До следующего расчёта открывать смену не нужно.",BLUE);
            card(ok?"ОФД подтвердил ФД № "+b.getString("lastFd"):"Проверьте ФН и ОФД",
                 "В очереди "+b.getString("ofdQueue")+"\nПредупреждения ФН "+b.getString("warnings"),ok?OK:ALERT);
            String flags=b.getString("connection","");
            int connection=flags.matches("[0-9]{1,6}")?Integer.parseInt(flags):0;
            String detail=(connection&1)!=0?"Соединение установлено":"Сейчас нет активного соединения";
            if((connection&4)!=0)detail+=" · ждём квитанцию";
            if(b.containsKey("firstQueued"))detail+="\nПервый в очереди ФД № "+b.getString("firstQueued")+"\nПоследний неотправленный "+b.getString("unsentTime");
            card("Связь с ОФД",detail,ok?BLUE:ALERT);
            boolean valid=true;
            for(String[] pair:new String[][]{{"company","tag1048"},{"address","tag1009"},{"place","tag1187"},{"sno","tag1062"},{"regSno","sno"}}){
                String v=b.getString(pair[0],"").trim();
                valid &= !v.isEmpty() && !"null".equals(v) && v.equals(b.getString(pair[1],"").trim());
            }
            valid &= "2".equals(b.getString("sno")) && "true".equals(b.getString("sender"))
                    && "16".equals(b.getString("fnNo")) && "16".equals(b.getString("regNo")) && "12".equals(b.getString("serial"));
            card(valid?"ИНН совпал  ·  УСН «Доходы»":"Сверьте реквизиты",b.getString("company")+"\n"+b.getString("address")+"\n"+b.getString("ofd"),valid?OK:ALERT);
            boolean msk="2".equals(b.getString("zone"));
            card("Часовая зона  ·  1011",msk?"Москва  ·  UTC+3":"Проверьте код "+b.getString("zone"),msk?OK:ALERT);
            card("Кассир в FiscalCore","Имя "+("true".equals(b.getString("cashierName"))?"задано":"не задано")
                +"  ·  ИНН "+("true".equals(b.getString("cashierInn"))?"задан":"не задан"),BLUE);
            card("Место расчётов  ·  1187",b.getString("place")+"\nДля чека в интернете проверьте передачу miropencart.ru и признака 1125.",ALERT);
        }
        card("Электронный чек","Отправка покупателю обязательна. Настройка бумаги относится только к будущим интернет-чекам MSPOS.",BLUE);
        Switch paper=new Switch(this);
        paper.setText(R.string.paper);
        paper.setTextColor(INK);
        paper.setMinHeight(dp(56));
        paper.setChecked(PrintPolicy.paper(this));
        paper.setOnCheckedChangeListener((btn,on)->PrintPolicy.set(this,on));
        list.addView(paper,new LinearLayout.LayoutParams(-1,-2));
        try(InputStream in=getAssets().open("preview.json"); BufferedReader reader=new BufferedReader(new InputStreamReader(in,"UTF-8"))){
            Preview p=new Preview(new JSONObject(reader.readLine()));
            String stamp=new java.text.SimpleDateFormat("dd.MM.yyyy HH:mm",java.util.Locale.ROOT).format(new java.util.Date(p.at*1000));
            card("Образец  ·  10,00 ₽",p.label+"\n1 шт.  ·  Полный расчёт\nБез НДС  ·  Безналичными\nАдрес покупателя заменён.",BLUE);
            card("Снимок сайта  ·  "+stamp,"Cloud-Чеки  ·  Закрытая покупка\nПроверка кассы не обновляет снимок.",BLUE);
            String current=b.getString("currentFfd","");
            String ffd="3".equals(current)?"1.1":"4".equals(current)?"1.2":"не определён";
            card("Формат документов","Касса "+ffd+"  ·  Настройка сайта "+p.ffd,ffd.equals(p.ffd)?OK:ALERT);
        }catch(Exception e){card("Нет проверенного образца","Обновите снимок заказа и повторите сборку.",ALERT);}
    }
}
