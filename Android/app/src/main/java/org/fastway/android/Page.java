package org.fastway.android;

import android.view.View;
import org.json.JSONObject;

abstract class Page extends Ui<MainActivity> {
    Page(MainActivity host) { super(host); }
    abstract View view();
    abstract void update(JSONObject status);
    void hidden() {}
    void dispose() {}
}
