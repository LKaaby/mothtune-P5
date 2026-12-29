# called from the engine by name
-keep class io.github.medinstead.mothtune.Engine {
    public static void onEvent(java.lang.String, java.lang.String);
    native <methods>;
}
