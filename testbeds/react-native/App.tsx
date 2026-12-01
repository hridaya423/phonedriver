import React, { useEffect, useRef, useState } from 'react';
import {
  Alert,
  BackHandler,
  Button,
  FlatList,
  Keyboard,
  LogBox,
  Modal,
  NativeModules,
  Pressable,
  ScrollView,
  StatusBar,
  StyleSheet,
  Switch,
  Text,
  TextInput,
  TouchableHighlight,
  TouchableOpacity,
  View,
} from 'react-native';
import { Picker } from '@react-native-picker/picker';
import Slider from '@react-native-community/slider';
import { WebView } from 'react-native-webview';
import {
  SafeAreaProvider,
  useSafeAreaInsets,
} from 'react-native-safe-area-context';

LogBox.ignoreAllLogs();

function emit(ev: string, fields: Record<string, unknown> = {}) {
  NativeModules.Putb.log(JSON.stringify({ ev, ...fields }));
}

const TABS = ['taps', 'form', 'list', 'sheet', 'deep', 'web'] as const;
type Tab = (typeof TABS)[number];
const TITLES: Record<Tab, string> = {
  taps: 'Taps',
  form: 'Form',
  list: 'List',
  sheet: 'Sheet',
  deep: 'Deep',
  web: 'Web',
};

export default function App() {
  return (
    <SafeAreaProvider>
      <StatusBar barStyle="dark-content" />
      <Shell />
    </SafeAreaProvider>
  );
}

function Shell() {
  const insets = useSafeAreaInsets();
  const [tab, setTab] = useState<Tab>('taps');
  const go = (t: Tab) => {
    setTab(t);
    emit('tab', { name: t });
  };
  const tabRef = useRef(tab);
  tabRef.current = tab;
  useEffect(() => {
    emit('tab', { name: 'taps' });
    const back = BackHandler.addEventListener('hardwareBackPress', () => {
      emit('back', { tab: tabRef.current });
      if (tabRef.current === 'taps') {
        return false;
      }
      go('taps');
      return true;
    });
    const shown = Keyboard.addListener('keyboardDidShow', () =>
      emit('keyboard', { shown: true }),
    );
    const hidden = Keyboard.addListener('keyboardDidHide', () =>
      emit('keyboard', { shown: false }),
    );
    return () => {
      back.remove();
      shown.remove();
      hidden.remove();
    };
  }, []);
  return (
    <View
      style={[
        styles.shell,
        { paddingTop: insets.top, paddingBottom: insets.bottom },
      ]}
    >
      <Text style={styles.title} accessibilityRole="header">
        {TITLES[tab]}
      </Text>
      <View style={styles.body}>
        {tab === 'taps' && <Taps />}
        {tab === 'form' && <Form />}
        {tab === 'list' && <List />}
        {tab === 'sheet' && <Sheets />}
        {tab === 'deep' && <Deep />}
        {tab === 'web' && <Web />}
      </View>
      <View style={styles.tabs}>
        {TABS.map(t => (
          <Pressable
            key={t}
            testID={`tab_${t}`}
            accessibilityRole="tab"
            accessibilityState={{ selected: t === tab }}
            style={styles.tab}
            onPress={() => go(t)}
          >
            <Text style={t === tab ? styles.tabOn : styles.tabOff}>
              {TITLES[t]}
            </Text>
          </Pressable>
        ))}
      </View>
    </View>
  );
}

function Taps() {
  const tap = (id: string) => () => emit('tap', { id });
  return (
    <View style={styles.pad}>
      <Button title="Primary" testID="b1" onPress={tap('b1')} />
      <TouchableOpacity testID="b2" style={styles.button} onPress={tap('b2')}>
        <Text style={styles.buttonText}>Opacity</Text>
      </TouchableOpacity>
      <TouchableHighlight
        testID="b3"
        style={styles.button}
        underlayColor="#1d4ed8"
        onPress={tap('b3')}
      >
        <Text style={styles.buttonText}>Highlight</Text>
      </TouchableHighlight>
      <Pressable
        testID="b4"
        style={styles.button}
        android_ripple={{ color: '#93c5fd' }}
        onPress={tap('b4')}
      >
        <Text style={styles.buttonText}>Ripple</Text>
      </Pressable>
      <Pressable testID="b5" style={styles.quiet} onPress={tap('b5')}>
        <Text>Quiet</Text>
      </Pressable>
      <TouchableOpacity
        testID="icon_star"
        style={styles.icon}
        onPress={tap('icon_star')}
      >
        <View style={styles.iconDot} />
      </TouchableOpacity>
      <Text style={styles.note}>Nothing here changes when you tap.</Text>
    </View>
  );
}

function Form() {
  const [name, setName] = useState('');
  const [password, setPassword] = useState('');
  const [notify, setNotify] = useState(false);
  const [terms, setTerms] = useState(false);
  const [volume, setVolume] = useState(3);
  const [fruit, setFruit] = useState('apple');
  return (
    <ScrollView
      contentContainerStyle={styles.pad}
      keyboardShouldPersistTaps="handled"
    >
      <TextInput
        testID="name"
        placeholder="Name"
        style={styles.input}
        value={name}
        onChangeText={v => {
          setName(v);
          emit('text', { field: 'name', value: v });
        }}
        onSubmitEditing={() => emit('submit', { field: 'name' })}
      />
      <TextInput
        testID="password"
        placeholder="Password"
        secureTextEntry
        style={styles.input}
        value={password}
        onChangeText={v => {
          setPassword(v);
          emit('text', { field: 'password', len: v.length });
        }}
      />
      <View style={styles.row}>
        <Text>Notifications</Text>
        <Switch
          testID="notify"
          value={notify}
          onValueChange={on => {
            setNotify(on);
            emit('toggle', { id: 'notify', on });
          }}
        />
      </View>
      <Pressable
        testID="terms"
        accessibilityRole="checkbox"
        accessibilityState={{ checked: terms }}
        style={styles.row}
        onPress={() => {
          setTerms(!terms);
          emit('toggle', { id: 'terms', on: !terms });
        }}
      >
        <View style={[styles.box, terms && styles.boxOn]} />
        <Text style={styles.grow}>Accept terms</Text>
      </Pressable>
      <Text>Volume {volume}</Text>
      <Slider
        testID="volume"
        minimumValue={0}
        maximumValue={10}
        step={1}
        value={volume}
        onSlidingComplete={v => {
          setVolume(v);
          emit('slider', { id: 'volume', value: v });
        }}
      />
      <Text>Fruit</Text>
      <Picker
        testID="fruit"
        mode="dropdown"
        selectedValue={fruit}
        onValueChange={v => {
          setFruit(v);
          emit('picked', { id: 'fruit', value: v });
        }}
      >
        <Picker.Item label="Apple" value="apple" />
        <Picker.Item label="Banana" value="banana" />
        <Picker.Item label="Cherry" value="cherry" />
      </Picker>
    </ScrollView>
  );
}

const ROW = 56;
const ROWS = Array.from({ length: 200 }, (_, n) => n);
const rowText = (n: number) => (n === 150 ? 'Row 150 Kestrel' : `Row ${n}`);

function List() {
  const height = useRef(0);
  const settle = useRef<ReturnType<typeof setTimeout> | null>(null);
  const ended = (y: number) => {
    emit('scroll', {
      y,
      first: Math.floor(y / ROW),
      last: Math.min(199, Math.floor((y + height.current - 1) / ROW)),
    });
  };
  return (
    <FlatList
      testID="rows"
      data={ROWS}
      keyExtractor={n => String(n)}
      getItemLayout={(_, n) => ({ length: ROW, offset: ROW * n, index: n })}
      onLayout={e => (height.current = e.nativeEvent.layout.height)}
      onScrollBeginDrag={e => emit('drag', { y: e.nativeEvent.contentOffset.y })}
      onScrollEndDrag={e => {
        const y = e.nativeEvent.contentOffset.y;
        emit('lift', { y, vy: e.nativeEvent.velocity?.y ?? null });
        settle.current = setTimeout(() => ended(y), 150);
      }}
      onMomentumScrollBegin={e => {
        emit('coast', { y: e.nativeEvent.contentOffset.y });
        if (settle.current) {
          clearTimeout(settle.current);
        }
      }}
      onMomentumScrollEnd={e => ended(e.nativeEvent.contentOffset.y)}
      renderItem={({ item: n }) => (
        <Pressable
          testID={`row_${n}`}
          style={styles.listRow}
          onPress={() => emit('row', { n, part: 'row' })}
        >
          <Text style={styles.grow}>{rowText(n)}</Text>
          <TouchableOpacity
            testID={`open_${n}`}
            style={styles.small}
            onPress={() => emit('row', { n, part: 'open' })}
          >
            <Text style={styles.buttonText}>Open</Text>
          </TouchableOpacity>
        </Pressable>
      )}
    />
  );
}

function Sheets() {
  const [sheet, setSheet] = useState<string | null>(null);
  const later = (label: string, delay: number) => () => {
    emit('sheet_asked', { from: label, delay });
    setTimeout(() => setSheet(label), delay);
  };
  const close = (via: string) => {
    emit('sheet', { from: sheet, shown: false, via });
    setSheet(null);
  };
  const dialog = () => {
    emit('dialog_open');
    Alert.alert(
      'Rename file?',
      'The file keeps its contents.',
      [
        { text: 'Cancel', onPress: () => emit('dialog', { button: 'Cancel' }) },
        { text: 'Rename', onPress: () => emit('dialog', { button: 'Rename' }) },
      ],
      {
        cancelable: true,
        onDismiss: () => emit('dialog', { button: 'dismissed' }),
      },
    );
  };
  return (
    <View style={styles.pad}>
      {[0, 300, 600, 1000].map(d => (
        <TouchableOpacity
          key={d}
          testID={`sheet_${d}`}
          style={styles.button}
          onPress={later(`sheet_${d}`, d)}
        >
          <Text style={styles.buttonText}>
            {d === 0 ? 'Sheet now' : `Sheet in ${d} ms`}
          </Text>
        </TouchableOpacity>
      ))}
      <Pressable
        testID="sheet_quiet"
        style={styles.quiet}
        onPress={later('sheet_quiet', 600)}
      >
        <Text>Quiet sheet</Text>
      </Pressable>
      <Pressable
        testID="sheet_quiet_1000"
        style={styles.quiet}
        onPress={later('sheet_quiet_1000', 1000)}
      >
        <Text>Quiet sheet in 1000 ms</Text>
      </Pressable>
      <TouchableOpacity testID="dialog" style={styles.button} onPress={dialog}>
        <Text style={styles.buttonText}>Open dialog</Text>
      </TouchableOpacity>
      <Modal
        visible={sheet !== null}
        transparent
        animationType="slide"
        onShow={() => emit('sheet', { from: sheet, shown: true })}
        onRequestClose={() => close('back')}
      >
        <View style={styles.scrim}>
          <View style={styles.sheet}>
            <Text style={styles.title}>Sheet from {sheet}</Text>
            <TouchableOpacity
              testID="sheet_close"
              style={styles.button}
              onPress={() => close('button')}
            >
              <Text style={styles.buttonText}>Close sheet</Text>
            </TouchableOpacity>
          </View>
        </View>
      </Modal>
    </View>
  );
}

function Nest({ depth }: { depth: number }): React.JSX.Element {
  if (depth === 0) {
    return (
      <TouchableOpacity
        testID="deep_button"
        style={styles.button}
        onPress={() => emit('tap', { id: 'deep_button' })}
      >
        <Text style={styles.buttonText}>Deep button</Text>
      </TouchableOpacity>
    );
  }
  return (
    <View style={styles.wrap}>
      <Nest depth={depth - 1} />
    </View>
  );
}

function Deep() {
  return (
    <ScrollView contentContainerStyle={styles.pad}>
      <Text>Sixty wrappers below.</Text>
      <Nest depth={60} />
    </ScrollView>
  );
}

const PAGE = `<!doctype html><meta name="viewport" content="width=device-width">
<body style="font:18px sans-serif;padding:16px">
<p><a href="#terms" id="terms" onclick="post({ev:'web_link'})">Read the terms</a></p>
<p><input id="email" placeholder="Email" style="font-size:18px;width:90%"
 oninput="post({ev:'web_text',value:this.value})"></p>
<p id="terms-text" hidden>The terms are short.</p>
<script>
function post(o){window.ReactNativeWebView.postMessage(JSON.stringify(o));
if(o.ev==='web_link'){document.getElementById('terms-text').hidden=false;}}
</script></body>`;

function Web() {
  return (
    <WebView
      testID="web"
      originWhitelist={['*']}
      source={{ html: PAGE }}
      onMessage={e => {
        const o = JSON.parse(e.nativeEvent.data);
        emit(o.ev, o);
      }}
    />
  );
}

const styles = StyleSheet.create({
  shell: { flex: 1, backgroundColor: '#fff' },
  title: { fontSize: 22, fontWeight: '600', padding: 16 },
  body: { flex: 1 },
  pad: { padding: 16, gap: 12 },
  tabs: { flexDirection: 'row', borderTopWidth: 1, borderColor: '#ddd' },
  tab: { flex: 1, alignItems: 'center', paddingVertical: 14 },
  tabOn: { fontWeight: '700', color: '#1d4ed8' },
  tabOff: { color: '#444' },
  button: {
    backgroundColor: '#2563eb',
    padding: 12,
    borderRadius: 6,
    alignItems: 'center',
  },
  buttonText: { color: '#fff', fontWeight: '600' },
  quiet: { padding: 12, backgroundColor: '#e5e7eb', alignItems: 'center' },
  icon: {
    width: 48,
    height: 48,
    borderRadius: 24,
    backgroundColor: '#2563eb',
    alignItems: 'center',
    justifyContent: 'center',
  },
  iconDot: { width: 16, height: 16, borderRadius: 8, backgroundColor: '#fff' },
  note: { color: '#666' },
  input: { borderWidth: 1, borderColor: '#999', borderRadius: 6, padding: 10 },
  row: { flexDirection: 'row', alignItems: 'center', gap: 12 },
  grow: { flex: 1 },
  box: { width: 22, height: 22, borderWidth: 2, borderColor: '#2563eb' },
  boxOn: { backgroundColor: '#2563eb' },
  listRow: {
    height: ROW,
    flexDirection: 'row',
    alignItems: 'center',
    paddingHorizontal: 16,
    borderBottomWidth: 1,
    borderColor: '#eee',
  },
  small: {
    backgroundColor: '#2563eb',
    paddingHorizontal: 12,
    paddingVertical: 6,
    borderRadius: 6,
  },
  scrim: {
    flex: 1,
    justifyContent: 'flex-end',
    backgroundColor: 'rgba(0,0,0,0.3)',
  },
  sheet: { backgroundColor: '#fff', padding: 16, gap: 12 },
  wrap: { borderLeftWidth: 1, borderColor: '#ccc', paddingLeft: 1 },
});
