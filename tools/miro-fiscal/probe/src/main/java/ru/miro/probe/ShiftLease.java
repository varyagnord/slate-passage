package ru.miro.probe;

/** A cashier identity never grants permission to take over another application's shift. */
final class ShiftLease {
    interface State {
        String read();
        void write(String value);
    }
    private final State state;
    ShiftLease(State state){ this.state=state; }
    private static String key(String fn,long fd,boolean open){
        if(!fn.matches("[0-9]{16}") || fd<1)throw new IllegalArgumentException();
        return fn+"/"+fd+"/"+(open?"open":"closed");
    }
    synchronized void acquire(String fn,long fd,boolean open,boolean idle,boolean clear){
        if(state.read()!=null || open || !idle || !clear)throw new IllegalStateException();
        state.write(key(fn,fd,false));
    }
    synchronized boolean owns(String fn,long fd,boolean open){
        return key(fn,fd,open).equals(state.read());
    }
    synchronized void advance(String fn,long before,boolean wasOpen,long after,boolean open){
        if(after!=before+1 || !owns(fn,before,wasOpen))throw new IllegalStateException();
        state.write(key(fn,after,open));
    }
    synchronized void release(boolean idle,boolean clear){
        if(!idle || !clear)throw new IllegalStateException();
        state.write(null);
    }
}
