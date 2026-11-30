import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

const _putb = MethodChannel('putb');

void emit(String ev, [Map<String, Object?> fields = const {}]) {
  _putb.invokeMethod('log', jsonEncode({'ev': ev, ...fields}));
}

void main() {
  runApp(const MainApp());
}

class MainApp extends StatelessWidget {
  const MainApp({super.key});

  @override
  Widget build(BuildContext context) {
    return const MaterialApp(debugShowCheckedModeBanner: false, home: Shell());
  }
}

const _tabs = ['taps', 'form', 'list', 'sheet', 'deep'];
const _titles = ['Taps', 'Form', 'List', 'Sheet', 'Deep'];
const _icons = [
  Icons.touch_app,
  Icons.edit,
  Icons.list,
  Icons.vertical_align_top,
  Icons.layers,
];

class Shell extends StatefulWidget {
  const Shell({super.key});

  @override
  State<Shell> createState() => _ShellState();
}

class _ShellState extends State<Shell> with WidgetsBindingObserver {
  int _tab = 0;
  bool _keyboard = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    emit('tab', {'name': 'taps'});
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  @override
  void didChangeMetrics() {
    final view = WidgetsBinding.instance.platformDispatcher.views.first;
    final shown = view.viewInsets.bottom > 0;
    if (shown != _keyboard) {
      _keyboard = shown;
      emit('keyboard', {'shown': shown});
    }
  }

  void _go(int i) {
    setState(() => _tab = i);
    emit('tab', {'name': _tabs[i]});
  }

  @override
  Widget build(BuildContext context) {
    return PopScope(
      canPop: _tab == 0,
      onPopInvokedWithResult: (didPop, _) {
        emit('back', {'tab': _tabs[_tab]});
        if (!didPop) _go(0);
      },
      child: Scaffold(
        appBar: AppBar(title: Text(_titles[_tab])),
        body: switch (_tab) {
          0 => const Taps(),
          1 => const FormScreen(),
          2 => const ListScreen(),
          3 => const Sheets(),
          _ => const Deep(),
        },
        bottomNavigationBar: NavigationBar(
          selectedIndex: _tab,
          onDestinationSelected: _go,
          destinations: [
            for (var i = 0; i < _tabs.length; i++)
              NavigationDestination(icon: Icon(_icons[i]), label: _titles[i]),
          ],
        ),
      ),
    );
  }
}

Widget tagged(String id, Widget child) =>
    Semantics(identifier: id, child: child);

class Taps extends StatelessWidget {
  const Taps({super.key});

  @override
  Widget build(BuildContext context) {
    void Function() tap(String id) => () => emit('tap', {'id': id});
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        tagged(
          'b1',
          ElevatedButton(
            key: const Key('b1'),
            onPressed: tap('b1'),
            child: const Text('Elevated'),
          ),
        ),
        tagged(
          'b2',
          FilledButton(
            key: const Key('b2'),
            onPressed: tap('b2'),
            child: const Text('Filled'),
          ),
        ),
        tagged(
          'b3',
          OutlinedButton(
            key: const Key('b3'),
            onPressed: tap('b3'),
            child: const Text('Outlined'),
          ),
        ),
        tagged(
          'b4',
          TextButton(
            key: const Key('b4'),
            onPressed: tap('b4'),
            child: const Text('Plain'),
          ),
        ),
        tagged(
          'b5',
          GestureDetector(
            key: const Key('b5'),
            onTap: tap('b5'),
            child: Container(
              color: const Color(0xFFE5E7EB),
              padding: const EdgeInsets.all(12),
              alignment: Alignment.center,
              child: const Text('Quiet'),
            ),
          ),
        ),
        Align(
          alignment: Alignment.centerLeft,
          child: tagged(
            'icon_star',
            IconButton(
              key: const Key('icon_star'),
              onPressed: tap('icon_star'),
              icon: const Icon(Icons.star),
            ),
          ),
        ),
        const Text('Nothing here changes when you tap.'),
      ],
    );
  }
}

class FormScreen extends StatefulWidget {
  const FormScreen({super.key});

  @override
  State<FormScreen> createState() => _FormScreenState();
}

class _FormScreenState extends State<FormScreen> {
  bool _notify = false;
  bool _terms = false;
  double _volume = 3;
  String _fruit = 'apple';
  final _date = TextEditingController();

  @override
  void dispose() {
    _date.dispose();
    super.dispose();
  }

  Future<void> _pickDate() async {
    final picked = await showDatePicker(
      context: context,
      initialDate: DateTime(2026, 11, 15),
      firstDate: DateTime(2020),
      lastDate: DateTime(2030),
    );
    if (picked == null) {
      emit('date', {'value': null});
      return;
    }
    final value = picked.toIso8601String().substring(0, 10);
    _date.text = value;
    emit('date', {'value': value});
  }

  @override
  Widget build(BuildContext context) {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        tagged(
          'name',
          TextField(
            key: const Key('name'),
            decoration: const InputDecoration(hintText: 'Name'),
            onChanged: (v) => emit('text', {'field': 'name', 'value': v}),
            onSubmitted: (_) => emit('submit', {'field': 'name'}),
          ),
        ),
        tagged(
          'password',
          TextField(
            key: const Key('password'),
            obscureText: true,
            decoration: const InputDecoration(hintText: 'Password'),
            onChanged: (v) =>
                emit('text', {'field': 'password', 'len': v.length}),
          ),
        ),
        Row(
          children: [
            const Expanded(child: Text('Notifications')),
            tagged(
              'notify',
              Switch(
                key: const Key('notify'),
                value: _notify,
                onChanged: (on) {
                  setState(() => _notify = on);
                  emit('toggle', {'id': 'notify', 'on': on});
                },
              ),
            ),
          ],
        ),
        tagged(
          'terms',
          CheckboxListTile(
            key: const Key('terms'),
            title: const Text('Accept terms'),
            value: _terms,
            onChanged: (on) {
              setState(() => _terms = on ?? false);
              emit('toggle', {'id': 'terms', 'on': on});
            },
          ),
        ),
        Text('Volume ${_volume.round()}'),
        tagged(
          'volume',
          Slider(
            key: const Key('volume'),
            min: 0,
            max: 10,
            divisions: 10,
            value: _volume,
            onChanged: (v) => setState(() => _volume = v),
            onChangeEnd: (v) => emit('slider', {'id': 'volume', 'value': v}),
          ),
        ),
        tagged(
          'fruit',
          DropdownButton<String>(
            key: const Key('fruit'),
            value: _fruit,
            onChanged: (v) {
              setState(() => _fruit = v!);
              emit('picked', {'id': 'fruit', 'value': v});
            },
            items: const [
              DropdownMenuItem(value: 'apple', child: Text('Apple')),
              DropdownMenuItem(value: 'banana', child: Text('Banana')),
              DropdownMenuItem(value: 'cherry', child: Text('Cherry')),
            ],
          ),
        ),
        tagged(
          'date',
          TextField(
            key: const Key('date'),
            controller: _date,
            readOnly: true,
            decoration: const InputDecoration(hintText: 'Date'),
            onTap: _pickDate,
          ),
        ),
      ],
    );
  }
}

const _row = 56.0;
String rowText(int n) => n == 150 ? 'Row 150 Kestrel' : 'Row $n';

class ListScreen extends StatelessWidget {
  const ListScreen({super.key});

  @override
  Widget build(BuildContext context) {
    return NotificationListener<ScrollEndNotification>(
      onNotification: (n) {
        final m = n.metrics;
        emit('scroll', {
          'first': (m.pixels / _row).floor(),
          'last': ((m.pixels + m.viewportDimension - 1) / _row).floor().clamp(
            0,
            199,
          ),
        });
        return false;
      },
      child: ListView.builder(
        itemCount: 200,
        itemExtent: _row,
        itemBuilder: (context, n) => ListTile(
          key: Key('row_$n'),
          title: Text(rowText(n)),
          onTap: () => emit('row', {'n': n, 'part': 'row'}),
          trailing: tagged(
            'open_$n',
            TextButton(
              key: Key('open_$n'),
              onPressed: () => emit('row', {'n': n, 'part': 'open'}),
              child: const Text('Open'),
            ),
          ),
        ),
      ),
    );
  }
}

class Sheets extends StatelessWidget {
  const Sheets({super.key});

  @override
  Widget build(BuildContext context) {
    void Function() later(String label, int delay) => () async {
      emit('sheet_asked', {'from': label, 'delay': delay});
      await Future<void>.delayed(Duration(milliseconds: delay));
      if (!context.mounted) return;
      final via = await showModalBottomSheet<String>(
        context: context,
        builder: (context) => _Sheet(label: label),
      );
      emit('sheet', {'from': label, 'shown': false, 'via': via ?? 'dismissed'});
    };
    Future<void> dialog() async {
      emit('dialog_open');
      final button = await showDialog<String>(
        context: context,
        builder: (context) => AlertDialog(
          title: const Text('Rename file?'),
          content: const Text('The file keeps its contents.'),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, 'Cancel'),
              child: const Text('Cancel'),
            ),
            TextButton(
              onPressed: () => Navigator.pop(context, 'Rename'),
              child: const Text('Rename'),
            ),
          ],
        ),
      );
      emit('dialog', {'button': button ?? 'dismissed'});
    }

    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        for (final d in [0, 300, 600, 1000])
          tagged(
            'sheet_$d',
            ElevatedButton(
              key: Key('sheet_$d'),
              onPressed: later('sheet_$d', d),
              child: Text(d == 0 ? 'Sheet now' : 'Sheet in $d ms'),
            ),
          ),
        tagged(
          'sheet_quiet',
          GestureDetector(
            key: const Key('sheet_quiet'),
            onTap: later('sheet_quiet', 600),
            child: Container(
              color: const Color(0xFFE5E7EB),
              padding: const EdgeInsets.all(12),
              alignment: Alignment.center,
              child: const Text('Quiet sheet'),
            ),
          ),
        ),
        tagged(
          'dialog',
          ElevatedButton(
            key: const Key('dialog'),
            onPressed: dialog,
            child: const Text('Open dialog'),
          ),
        ),
      ],
    );
  }
}

class _Sheet extends StatefulWidget {
  const _Sheet({required this.label});

  final String label;

  @override
  State<_Sheet> createState() => _SheetState();
}

class _SheetState extends State<_Sheet> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback(
      (_) => emit('sheet', {'from': widget.label, 'shown': true}),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text('Sheet from ${widget.label}'),
          tagged(
            'sheet_close',
            FilledButton(
              key: const Key('sheet_close'),
              onPressed: () => Navigator.pop(context, 'button'),
              child: const Text('Close sheet'),
            ),
          ),
        ],
      ),
    );
  }
}

class Deep extends StatelessWidget {
  const Deep({super.key});

  @override
  Widget build(BuildContext context) {
    Widget child = tagged(
      'deep_button',
      ElevatedButton(
        key: const Key('deep_button'),
        onPressed: () => emit('tap', {'id': 'deep_button'}),
        child: const Text('Deep button'),
      ),
    );
    for (var i = 0; i < 60; i++) {
      child = Padding(
        padding: const EdgeInsets.only(left: 1),
        child: DecoratedBox(
          decoration: const BoxDecoration(
            border: Border(left: BorderSide(color: Color(0xFFCCCCCC))),
          ),
          child: child,
        ),
      );
    }
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [const Text('Sixty wrappers below.'), child],
    );
  }
}
