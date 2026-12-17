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
        TerminalService.start(this);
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
        controls();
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
        card("Печать на бумаге","Электронные чеки и передача в ОФД работают независимо. Настройки действуют на следующие документы этого приложения.",BLUE);
        printChoice(false);
        printChoice(true);
        try(InputStream in=getAssets().open("preview.json"); BufferedReader reader=new BufferedReader(new InputStreamReader(in,"UTF-8"))){
            Preview p=new Preview(new JSONObject(reader.readLine()));
            String stamp=new java.text.SimpleDateFormat("dd.MM.yyyy HH:mm",java.util.Locale.ROOT).format(new java.util.Date(p.at*1000));
            card("Образец  ·  10,00 ₽",p.label+"\n1 шт.  ·  Полный расчёт\nБез НДС  ·  Безналичными\nАдрес покупателя заменён.",BLUE);
            card("Снимок сайта  ·  "+stamp,"Пример закрытой покупки\nПроверка кассы не обновляет снимок.",BLUE);
            String current=b.getString("currentFfd","");
            String ffd="3".equals(current)?"1.1":"4".equals(current)?"1.2":"не определён";
            card("Формат документов","Касса "+ffd+"  ·  Настройка сайта "+p.ffd,ffd.equals(p.ffd)?OK:ALERT);
        }catch(Exception e){card("Нет проверенного образца","Обновите снимок заказа и повторите сборку.",ALERT);}
    }
    private static int digit(String value,int... weights){
        int sum=0;
        for(int i=0;i<weights.length;i++)sum+=weights[i]*(value.charAt(i)-'0');
        return sum%11%10;
    }
    static boolean validInn(String v){
        return v.matches("[0-9]{12}") && !v.matches("0+") &&
            digit(v,7,2,4,10,3,5,9,4,6,8)==v.charAt(10)-'0' &&
            digit(v,3,7,2,4,10,3,5,9,4,6,8)==v.charAt(11)-'0';
    }
    private void controls(){
        android.content.SharedPreferences prefs=TerminalService.prefs(this);
        boolean active=prefs.getBoolean("auto",false);
        long age=System.currentTimeMillis()-prefs.getLong("updated",0);
        card(active?"Управление сайтом":"Ручная работа в 1С",
            age>=0 && age<45000?prefs.getString("status","Проверка"):"Нет свежих данных. Обновите состояние.",BLUE);
        if(!prefs.contains("pair"))return;
        Button action=new Button(this);
        action.setAllCaps(false);
        action.setText(active?"Запросить возврат в 1С":"Передать кассу сайту");
        action.setEnabled(!prefs.getBoolean("stop",false));
        if(!active && prefs.contains("cashier")){
            action.setText("Возобновить автоматическую работу");
            Button forget=new Button(this);
            forget.setText("Удалить профиль кассира");
            forget.setAllCaps(false);
            forget.setOnClickListener(v->{
                if(prefs.getBoolean("auto",false))return;
                prefs.edit().remove("cashier").remove("candidate").remove("import").apply();
                refresh();
            });
            list.addView(forget,new LinearLayout.LayoutParams(-1,dp(52)));
        }
        action.setOnClickListener(v->{
            if(!active && !prefs.getBoolean("auto",false) && prefs.contains("cashier")){
                prefs.edit().putBoolean("auto",true).putBoolean("handover",true).remove("stop").remove("updated").apply();
                TerminalService.start(this);refresh();return;
            }
            android.app.AlertDialog.Builder builder=new android.app.AlertDialog.Builder(this)
                .setNegativeButton("Отмена",null);
            if(active){
                builder.setTitle("Остановить новые задания?")
                    .setMessage("Сначала поставьте оплаты на паузу в магазине. Профиль сохранится. До подтверждения возврата не запускайте 1С.")
                    .setPositiveButton("Остановить",(d,i)->{
                        prefs.edit().putBoolean("stop",true).apply();
                        TerminalService.start(this);refresh();
                    }).show();
                return;
            }
            LinearLayout panel=new LinearLayout(this);
            panel.setOrientation(LinearLayout.VERTICAL);
            panel.setPadding(dp(18),0,dp(18),0);
            EditText name=new EditText(this),inn=new EditText(this);
            name.setHint("Должность и фамилия кассира");
            name.setSingleLine();
            inn.setHint("ИНН кассира");
            inn.setInputType(android.text.InputType.TYPE_CLASS_NUMBER);
            name.setSaveEnabled(false);inn.setSaveEnabled(false);
            if("review".equals(prefs.getString("import","")) && prefs.contains("candidate")){
                try{
                    String[] verified=Vault.decrypt(prefs.getString("candidate","")).split("[|]");
                    name.setText(verified[0]);inn.setText(verified[1]);
                }catch(Exception invalid){name.setText("");inn.setText("");}
            }
            panel.addView(name);panel.addView(inn);
            android.app.AlertDialog dialog=builder.setTitle("Проверьте кассира")
                .setMessage("Проверьте должность, фамилию и ИНН. Для передачи кассы сайту закройте смену и выйдите из 1С. Не открывайте 1С до возврата управления.")
                .setView(panel).setPositiveButton("Передать",null).create();
            dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            dialog.show();
            dialog.getButton(-1).setOnClickListener(button->{
                String n=name.getText().toString().trim(),id=inn.getText().toString().trim();
                if(!n.matches("[А-Яа-яЁё .-]{4,60}") || !n.matches(".*[А-Яа-яЁё]{2}.*")){
                    name.setError("Проверьте имя и должность");return;
                }
                if(!validInn(id)){inn.setError("Проверьте ИНН кассира");return;}
                try{
                    String box=Vault.seal(n,id);
                    if(!(n+"|"+id).equals(Vault.decrypt(box)) || prefs.getBoolean("auto",false))throw new IllegalStateException();
                    if(!prefs.edit().putString("cashier",box).remove("import").remove("candidate").putBoolean("auto",true).putBoolean("handover",true)
                        .remove("stop").remove("updated").commit())throw new IOException();
                    dialog.dismiss();TerminalService.start(this);refresh();
                }catch(Exception e){inn.setError("Не удалось сохранить данные кассира");}
            });
        });
        list.addView(action,new LinearLayout.LayoutParams(-1,dp(52)));
        if(!active && prefs.contains("candidate")){
            card("Подтвердите личность","Имя из отчёта закрытия смены. ИНН предоставлен отдельно. Исправьте данные, если требуется.",ALERT);
            action.setText("Проверить кассира и передать сайту");
        }
    }

    private void printChoice(boolean report){
        Switch sw=new Switch(this);
        if(report)sw.setText("Открытие и закрытие смены");
        else sw.setText(R.string.paper);
        sw.setTextColor(INK);
        sw.setMinHeight(dp(56));
        sw.setSwitchMinWidth(dp(54));
        sw.setSwitchPadding(dp(12));
        int[][] states={{android.R.attr.state_checked},{}};
        sw.setTrackTintList(new android.content.res.ColorStateList(states,new int[]{0xff234bdc,0xff64748b}));
        sw.setThumbTintList(android.content.res.ColorStateList.valueOf(0xffffffff));
        sw.setChecked(report?PrintPolicy.reports(this):PrintPolicy.paper(this));
        sw.setOnCheckedChangeListener((btn,on)->{
            if(report)PrintPolicy.setReports(this,on);
            else PrintPolicy.set(this,on);
        });
        list.addView(sw,new LinearLayout.LayoutParams(-1,-2));
    }
}
