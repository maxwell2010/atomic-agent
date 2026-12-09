using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Win32;

public sealed class LauncherConfig {
    public string InstallDir="", DataDir="", Workspace="", Provider="", Model="", Label="", Project="atomic-agent", Backend="disabled", Python="", ProviderKeyFile="", ManagedModelPath="", ManagedRuntimeArchive="";
    public int Port=8088;
    public bool Browser=false,AutoUpdates=true,ManagedModel=false,ProviderLoopback=false;
}
public sealed class Discovery { public LauncherConfig Config;public string State; }
public static class AtomicAgentLauncher {
    static readonly string BundleRoot=AppDomain.CurrentDomain.BaseDirectory.TrimEnd(Path.DirectorySeparatorChar);
    static readonly string PointerDir=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"AtomicAgent");
    static readonly string PointerPath=Path.Combine(PointerDir,"launcher.json");
    static readonly JavaScriptSerializer Json=new JavaScriptSerializer();
    public static string Quote(string arg) {
        if(arg==null)throw new ArgumentNullException("arg");if(arg.IndexOf('\0')>=0)throw new ArgumentException("NUL in argument");
        var s=new StringBuilder("\"");int slashes=0;
        foreach(char c in arg){if(c=='\\'){slashes++;continue;}if(c=='\"'){s.Append('\\',slashes*2+1);s.Append(c);}else{s.Append('\\',slashes);s.Append(c);}slashes=0;}
        s.Append('\\',slashes*2);s.Append('"');return s.ToString();
    }
    public static void Validate(LauncherConfig c) {
        foreach(string value in new[]{c.InstallDir,c.DataDir,c.Workspace}){
            if(String.IsNullOrWhiteSpace(value)||!Path.IsPathRooted(value)||value.StartsWith("\\\\")||value.StartsWith("//")||value.IndexOfAny(new[]{'\r','\n','\0',','})>=0)throw new ArgumentException("Выберите абсолютные локальные папки без запятых и управляющих символов.");
            string full=Path.GetFullPath(value).TrimEnd('\\','/');if(full.Length<=3)throw new ArgumentException("Корень диска использовать нельзя.");
            var d=new DirectoryInfo(full);while(d!=null){if(d.Exists&&(d.Attributes&FileAttributes.ReparsePoint)!=0)throw new ArgumentException("Папки со ссылками или junction не поддерживаются.");d=d.Parent;}
        }
        string install=Path.GetFullPath(c.InstallDir).TrimEnd('\\','/')+"\\",work=Path.GetFullPath(c.Workspace).TrimEnd('\\','/')+"\\";
        if(install.StartsWith(work,StringComparison.OrdinalIgnoreCase)||work.StartsWith(install,StringComparison.OrdinalIgnoreCase))throw new ArgumentException("Данные приложения и проекты должны находиться в отдельных, невложенных папках.");
        string data=Path.GetFullPath(c.DataDir).TrimEnd('\\','/')+"\\";
        if(data.StartsWith(work,StringComparison.OrdinalIgnoreCase)||work.StartsWith(data,StringComparison.OrdinalIgnoreCase)||data.Equals(install,StringComparison.OrdinalIgnoreCase)||data.StartsWith(install+"versions\\",StringComparison.OrdinalIgnoreCase))throw new ArgumentException("Данные должны быть вне проектов и каталога версий приложения.");
        Uri u;if(!Uri.TryCreate(c.Provider,UriKind.Absolute,out u)||(u.Scheme!="http"&&u.Scheme!="https")||u.UserInfo!=""||u.Query!=""||u.Fragment!="")throw new ArgumentException("Укажите HTTP/HTTPS URL провайдера без ключей, паролей, query и fragment.");
        if(!String.IsNullOrEmpty(c.ProviderKeyFile)&&u.Scheme!="https")throw new ArgumentException("Провайдер с ключом должен использовать HTTPS.");
        if(u.IsLoopback)throw new ArgumentException("В Docker localhost означает сам контейнер. Для сервера модели на этом ПК используйте host.docker.internal.");
        if(String.IsNullOrWhiteSpace(c.Model)||c.Model.Length>128||c.Model.IndexOfAny(new[]{'\r','\n','\0'})>=0)throw new ArgumentException("Укажите идентификатор модели.");
        if(c.Label.Length>128||c.Label.IndexOfAny(new[]{'\r','\n','\0'})>=0)throw new ArgumentException("Неверное отображаемое имя модели.");
        if(!System.Text.RegularExpressions.Regex.IsMatch(c.Project,"^[a-z][a-z0-9-]{2,30}$"))throw new ArgumentException("Имя установки: 3-31 строчных латинских букв, цифр или дефисов.");
        if(c.Port<1024||c.Port>65535)throw new ArgumentException("Порт должен быть от 1024 до 65535.");
        if(c.Backend!="disabled"&&c.Backend!="docker")throw new ArgumentException("Неизвестный исполнитель.");
    }
    public static string Capture(string exe,IEnumerable<string> args,int timeout) {
        var argv=new List<string>();foreach(var arg in args)argv.Add(Quote(arg));
        using(var p=new Process()){
            var output=new StringBuilder();var gate=new object();int drained=0;
            DataReceivedEventHandler collect=(sender,e)=>{if(e.Data==null){Interlocked.Increment(ref drained);return;}lock(gate){if(output.Length<1048576)output.AppendLine(e.Data);}};
            p.StartInfo=new ProcessStartInfo(exe,String.Join(" ",argv)){UseShellExecute=false,CreateNoWindow=true,WindowStyle=ProcessWindowStyle.Hidden,RedirectStandardOutput=true,RedirectStandardError=true,StandardOutputEncoding=new UTF8Encoding(false),StandardErrorEncoding=new UTF8Encoding(false)};
            p.OutputDataReceived+=collect;p.ErrorDataReceived+=collect;p.Start();p.BeginOutputReadLine();p.BeginErrorReadLine();
            if(!p.WaitForExit(timeout)){try{p.Kill();p.WaitForExit(2000);}catch{}throw new TimeoutException("Операция не завершилась вовремя. Проверьте статус установки перед повтором.");}
            var timer=Stopwatch.StartNew();while(Volatile.Read(ref drained)<2&&timer.ElapsedMilliseconds<1000)Thread.Sleep(10);
            string text;lock(gate)text=output.ToString();if(p.ExitCode!=0)throw new InvalidOperationException(text.Length>12000?text.Substring(0,12000):text);return text;
        }
    }
    static string ApplicationRoot(LauncherConfig c) {
        string pointer=Path.Combine(c.InstallDir,"current.json");
        if(File.Exists(pointer)){
            var current=Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(pointer,Encoding.UTF8));object value;
            if(!current.TryGetValue("path",out value)||!(value is string))throw new Exception("Недопустимый указатель версии приложения.");
            string root=(string)value;string allowed=Path.GetFullPath(Path.Combine(c.InstallDir,"versions"))+Path.DirectorySeparatorChar;
            string full=Path.GetFullPath(Path.Combine(c.InstallDir,root));if(Path.IsPathRooted(root)||!full.StartsWith(allowed,StringComparison.OrdinalIgnoreCase))throw new Exception("Недопустимый путь версии приложения.");
            if(!File.Exists(Path.Combine(full,"deploy.py")))throw new Exception("Версия приложения неполная.");return full;
        }
        return BundleRoot;
    }
    static bool PythonValid(string path) {
        if(String.IsNullOrWhiteSpace(path)||!File.Exists(path)||!Path.GetFileName(path).Equals("python.exe",StringComparison.OrdinalIgnoreCase))return false;
        try{return Capture(path,new[]{"-I","-c","import sys; assert sys.version_info >= (3,12); print('ready')"},8000).Trim()=="ready";}catch{return false;}
    }
    static string FindPython(LauncherConfig c,string app) {
        foreach(string p in new[]{Path.Combine(app,"runtime","python.exe"),Path.Combine(BundleRoot,"runtime","python.exe"),Path.Combine(c.InstallDir,"runtime","python.exe"),c.Python})if(PythonValid(p))return p;
        foreach(var hive in new[]{Registry.CurrentUser,Registry.LocalMachine})using(var core=hive.OpenSubKey(@"Software\Python\PythonCore")){
            if(core==null)continue;foreach(string version in core.GetSubKeyNames())using(var install=core.OpenSubKey(version+@"\InstallPath")){
                if(install==null)continue;string p=install.GetValue("ExecutablePath") as string;if(p==null){string dir=install.GetValue(null) as string;if(dir!=null)p=Path.Combine(dir,"python.exe");}if(PythonValid(p))return p;
            }
        }
        throw new Exception("Не найден Python 3.12+. Используйте полный выпуск с runtime/python.exe или выберите установленный Python. Загрузки и установка программ автоматически не выполняются.");
    }
    static IEnumerable<string> DeployArgs(LauncherConfig c,string app,string mode) {
        var args=new List<string>(new[]{"-I",Path.Combine(app,"deploy.py"),"--mode",mode,"--install-dir",c.InstallDir,"--data-dir",c.DataDir,"--workspace",c.Workspace,"--provider",c.Provider,"--model",c.Model,"--model-label",String.IsNullOrWhiteSpace(c.Label)?c.Model:c.Label,"--project",c.Project,"--execution-backend",c.Backend,"--ui-port",c.Port.ToString(),"--browser-enabled",c.Browser?"true":"false"});if(!String.IsNullOrEmpty(c.ProviderKeyFile))args.AddRange(new[]{"--provider-key-file",c.ProviderKeyFile});if(c.ManagedModel)args.AddRange(new[]{"--managed-model","true","--managed-model-path",c.ManagedModelPath,"--managed-runtime-archive",c.ManagedRuntimeArchive});if(c.ProviderLoopback)args.AddRange(new[]{"--provider-loopback-host","true"});return args;
    }
    static void PrivateDirectory(string path){Directory.CreateDirectory(path);var acl=new DirectorySecurity();acl.SetAccessRuleProtection(true,false);var flags=InheritanceFlags.ContainerInherit|InheritanceFlags.ObjectInherit;acl.AddAccessRule(new FileSystemAccessRule(WindowsIdentity.GetCurrent().User,FileSystemRights.FullControl,flags,PropagationFlags.None,AccessControlType.Allow));acl.AddAccessRule(new FileSystemAccessRule(new SecurityIdentifier(WellKnownSidType.LocalSystemSid,null),FileSystemRights.FullControl,flags,PropagationFlags.None,AccessControlType.Allow));Directory.SetAccessControl(path,acl);}
    static void Save(LauncherConfig c){PrivateDirectory(PointerDir);File.WriteAllText(PointerPath,Json.Serialize(c),new UTF8Encoding(false));}
    static void SaveUpdatePolicy(LauncherConfig c){
        if(String.IsNullOrWhiteSpace(c.DataDir))return;string path=Path.Combine(c.DataDir,"settings.json");if(!File.Exists(path))return;
        var settings=Json.Deserialize<Dictionary<string,object>>(File.ReadAllText(path,Encoding.UTF8));object project;
        if(!settings.TryGetValue("project",out project)||(string)project!=c.Project)throw new Exception("Настройки другой установки не изменялись.");
        settings["autoUpdates"]=c.AutoUpdates;string temp=path+".launcher-"+Guid.NewGuid().ToString("N");
        try{File.WriteAllText(temp,Json.Serialize(settings),new UTF8Encoding(false));File.Replace(temp,path,null);}finally{if(File.Exists(temp))File.Delete(temp);}
    }
    static LauncherConfig Load(){try{return Json.Deserialize<LauncherConfig>(File.ReadAllText(PointerPath,Encoding.UTF8))??new LauncherConfig();}catch{return new LauncherConfig();}}
    static Discovery Discover(LauncherConfig original,string app,string python) {
        string script=Path.Combine(app,"bootstrap.py");if(!File.Exists(script))return new Discovery{Config=original,State="model-selection-required"};
        var result=Json.Deserialize<Dictionary<string,object>>(Capture(python,new[]{"-I",script,"--mode","discover"},60000));
        var c=Json.Deserialize<LauncherConfig>(Json.Serialize(original));object value;
        if(result.TryGetValue("defaults",out value)&&value is Dictionary<string,object>){var d=(Dictionary<string,object>)value;
            if(d.TryGetValue("installRoot",out value)&&value is string)c.InstallDir=(string)value;
            if(d.TryGetValue("dataDir",out value)&&value is string)c.DataDir=(string)value;
            if(d.TryGetValue("workspaceRoot",out value)&&value is string)c.Workspace=(string)value;
            if(d.TryGetValue("uiPort",out value))c.Port=Convert.ToInt32(value);
            if(d.TryGetValue("project",out value)&&value is string)c.Project=(string)value;
            if(d.TryGetValue("executionBackend",out value)&&value is string)c.Backend=(string)value;
            if(d.TryGetValue("browserEnabled",out value)&&value is bool)c.Browser=(bool)value;
        }
        if(result.TryGetValue("provider",out value)&&value is Dictionary<string,object>){var p=(Dictionary<string,object>)value;if(p.TryGetValue("baseUrl",out value)&&value is string)c.Provider=(string)value;if(p.TryGetValue("modelId",out value)&&value is string)c.Model=(string)value;if(p.TryGetValue("managedModel",out value)&&value is bool)c.ManagedModel=(bool)value;if(p.TryGetValue("modelPath",out value)&&value is string)c.ManagedModelPath=(string)value;if(p.TryGetValue("runtimeArchive",out value)&&value is string)c.ManagedRuntimeArchive=(string)value;if(p.TryGetValue("providerLoopbackHost",out value)&&value is bool)c.ProviderLoopback=(bool)value;}
        string state=result.TryGetValue("state",out value)&&value is string?(string)value:"model-selection-required";
        return new Discovery{Config=c,State=state};
    }
    static string Update(LauncherConfig c,string app,string python) {
        string updater=Path.Combine(app,"updater.py");if(!File.Exists(updater))return "Проверка обновлений недоступна в этой сборке.";
        string output=Capture(python,new[]{"-I",updater,"--install-root",c.InstallDir,"--data-dir",c.DataDir,"check"},60000);
        var result=Json.Deserialize<Dictionary<string,object>>(output);object status,available;
        bool newer=result.TryGetValue("status",out status)&&((string)status=="available"||(string)status=="update_available");
        if(result.TryGetValue("update_available",out available)&&available is bool)newer|=(bool)available;
        if(!newer)return "Обновления проверены. "+output;
        // The signed updater owns verification, active-job checks, backup and rollback.
        return Capture(python,new[]{"-I",updater,"--install-root",c.InstallDir,"--data-dir",c.DataDir,"apply"},300000);
    }
    static void UpdateLog(LauncherConfig c,string text){try{if(Directory.Exists(c.DataDir))File.AppendAllText(Path.Combine(c.DataDir,"launcher-updates.log"),DateTimeOffset.Now.ToString("o")+" "+text+Environment.NewLine,Encoding.UTF8);}catch{}}
    static void StartWatcher(LauncherConfig c){if(!c.AutoUpdates||!File.Exists(Path.Combine(c.InstallDir,"current.json")))return;Process.Start(new ProcessStartInfo(Application.ExecutablePath,"--watch-updates"){UseShellExecute=false,CreateNoWindow=true,WindowStyle=ProcessWindowStyle.Hidden});}
    static int WatchUpdates(){
        string name=@"Local\AtomicAgentUpdates-"+WindowsIdentity.GetCurrent().User.Value;
        using(var mutex=new Mutex(false,name)){
            bool owner=false;try{try{owner=mutex.WaitOne(0);}catch(AbandonedMutexException){owner=true;}if(!owner)return 0;
                while(true){var c=Load();if(!c.AutoUpdates||!File.Exists(PointerPath))return 0;try{Validate(c);string app=ApplicationRoot(c),python=FindPython(c,app);UpdateLog(c,Update(c,app,python));}catch(Exception ex){UpdateLog(c,"Обновление не применено; текущая версия сохранена: "+ex.Message);}
                    for(int i=0;i<360;i++){Thread.Sleep(60000);if(!Load().AutoUpdates)return 0;}
                }
            }finally{if(owner)mutex.ReleaseMutex();}
        }
    }
    public static int SelfTest(){
        string drive=Path.GetPathRoot(Environment.SystemDirectory);
        string trailing=Path.Combine(drive,"folder")+Path.DirectorySeparatorChar;
        if(Quote("")!="\"\""||Quote("a b")!="\"a b\""||Quote("a\"b")!="\"a\\\"b\""||Quote(trailing)!="\""+trailing+"\\\"")return 1;
        var c=new LauncherConfig{InstallDir=Path.Combine(drive,"Atomic Agent Test","Приложение"),DataDir=Path.Combine(drive,"Atomic Agent Test","Данные"),Workspace=Path.Combine(drive,"Atomic Projects Test","Проекты"),Provider="http://host.docker.internal:9000/v1",Model="model-test"};Validate(c);
        c.Workspace=Path.Combine(c.InstallDir,"projects");try{Validate(c);return 2;}catch(ArgumentException){}
        c.Workspace=Path.Combine(drive,"Atomic Projects Test","Проекты");c.Provider="http://secret@example.com/v1";try{Validate(c);return 3;}catch(ArgumentException){}
        if(PythonValid(Path.Combine(Path.GetTempPath(),"atomic-missing-runtime-"+Guid.NewGuid().ToString("N"),"python.exe")))return 4;
        try{Json.Deserialize<LauncherConfig>("{invalid");return 5;}catch{}
        if(Json.Deserialize<LauncherConfig>(Json.Serialize(new LauncherConfig{Model="Тест с пробелами"})).Model!="Тест с пробелами")return 6;
        string[] samples={"--echo-args","","with spaces","Юникод папка","quote\"value",Path.Combine(drive,"folder with spaces")+Path.DirectorySeparatorChar,"backslash"+Path.DirectorySeparatorChar+"before"+Path.DirectorySeparatorChar};
        var actual=Json.Deserialize<string[]>(Capture(Application.ExecutablePath,samples,8000));
        if(actual.Length!=samples.Length-1)return 7;for(int i=1;i<samples.Length;i++)if(samples[i]!=actual[i-1])return 8;
        var selection=new LauncherConfig{ProviderLoopback=true};var deploymentArgs=new List<string>(DeployArgs(selection,BundleRoot,"check"));
        int loopback=deploymentArgs.IndexOf("--provider-loopback-host");if(loopback<0||deploymentArgs[loopback+1]!="true"||deploymentArgs.Contains("--provider-loopback"))return 9;
        selection.ProviderLoopback=false;if(new List<string>(DeployArgs(selection,BundleRoot,"check")).Contains("--provider-loopback-host"))return 10;
        return 0;
    }
    [STAThread] public static int Main(string[] args){
        // WinExe may have redirected handles without an attached console. SetOut
        // avoids SetConsoleOutputCP, which can fail in that situation.
        try{Console.SetOut(new StreamWriter(Console.OpenStandardOutput(),new UTF8Encoding(false)){AutoFlush=true});Console.SetError(new StreamWriter(Console.OpenStandardError(),new UTF8Encoding(false)){AutoFlush=true});}catch{}
        if(args.Length>0&&args[0]=="--echo-args"){var echo=new string[args.Length-1];Array.Copy(args,1,echo,0,echo.Length);Console.Write(Json.Serialize(echo));return 0;}
        if(Array.IndexOf(args,"--self-test")>=0)return SelfTest();
        if(Array.IndexOf(args,"--watch-updates")>=0)return WatchUpdates();
        if(Array.IndexOf(args,"--update-once")>=0){if(Array.IndexOf(args,"--test-ui")>=0)return SelfTest();try{var c=Load();Validate(c);string app=ApplicationRoot(c);UpdateLog(c,Update(c,app,FindPython(c,app)));return 0;}catch{return 1;}}
        bool testUI=Array.IndexOf(args,"--test-ui")>=0||Path.GetFileName(Application.ExecutablePath).Equals("AtomicAgent.Test.exe",StringComparison.OrdinalIgnoreCase);
        Application.EnableVisualStyles();Application.SetCompatibleTextRenderingDefault(false);
        var cfg=Load();if(String.IsNullOrEmpty(cfg.InstallDir))cfg.InstallDir=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"AtomicAgentApp");if(String.IsNullOrEmpty(cfg.DataDir))cfg.DataDir=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"AtomicAgentData");if(String.IsNullOrEmpty(cfg.Workspace))cfg.Workspace=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments),"AtomicProjects");
        if(testUI){string testRoot=Path.Combine(Path.GetTempPath(),"AtomicAgentLauncherTest-"+Guid.NewGuid().ToString("N"));cfg=new LauncherConfig{InstallDir=Path.Combine(testRoot,"Приложение"),DataDir=Path.Combine(testRoot,"Данные"),Workspace=Path.Combine(testRoot,"Проекты"),Provider="http://host.docker.internal:9000/v1",Model="test-model",Label="Тестовая модель"};}
        if(!testUI&&File.Exists(Path.Combine(cfg.InstallDir,"current.json"))){
            try{string currentExe=Path.Combine(ApplicationRoot(cfg),"Atomic Agent.exe");
                if(File.Exists(currentExe)&&!Path.GetFullPath(currentExe).Equals(Path.GetFullPath(Application.ExecutablePath),StringComparison.OrdinalIgnoreCase)){
                    var forwarded=new List<string>();foreach(string arg in args)forwarded.Add(Quote(arg));
                    Process.Start(new ProcessStartInfo(currentExe,String.Join(" ",forwarded)){UseShellExecute=false,CreateNoWindow=true});return 0;
                }
            }catch(Exception ex){MessageBox.Show("Не удалось открыть выбранную версию: "+ex.Message,"Candy от MintCandy",MessageBoxButtons.OK,MessageBoxIcon.Error);return 1;}
        }
        var form=new Form{Text="Candy от MintCandy - установка и запуск",ClientSize=new Size(720,440),MinimumSize=new Size(620,400),StartPosition=FormStartPosition.CenterScreen,Font=new Font("Segoe UI",9),Icon=SystemIcons.Application};
        bool advanced=false;var fields=new TableLayoutPanel{Visible=false,Dock=DockStyle.Top,Height=495,ColumnCount=3,Padding=new Padding(16),AutoSize=false};fields.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute,190));fields.ColumnStyles.Add(new ColumnStyle(SizeType.Percent,100));fields.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute,82));
        var inputs=new Dictionary<string,TextBox>();int row=0;
        Action<string,string,string,bool> field=(key,label,value,browse)=>{fields.RowStyles.Add(new RowStyle(SizeType.Absolute,34));fields.Controls.Add(new Label{Text=label,AutoSize=true,Anchor=AnchorStyles.Left},0,row);var input=new TextBox{Text=value,Dock=DockStyle.Fill};inputs[key]=input;fields.Controls.Add(input,1,row);if(browse){var choose=new Button{Text="Обзор...",Dock=DockStyle.Fill};choose.Click+=(s,e)=>{if(key=="python"||key=="key"){using(var picker=new OpenFileDialog{Filter=key=="python"?"Python|python.exe":"Key file|*.*"})if(picker.ShowDialog()==DialogResult.OK)input.Text=picker.FileName;}else using(var picker=new FolderBrowserDialog{SelectedPath=input.Text,Description=label})if(picker.ShowDialog()==DialogResult.OK)input.Text=picker.SelectedPath;};fields.Controls.Add(choose,2,row);}row++;};
        field("install","Каталог приложения",cfg.InstallDir,true);field("data","Настройки и данные",cfg.DataDir,true);field("workspace","Папка проектов",cfg.Workspace,true);field("provider","URL провайдера модели",cfg.Provider,false);field("model","Идентификатор модели",cfg.Model,false);field("label","Имя модели в интерфейсе",cfg.Label,false);field("project","Имя установки",cfg.Project,false);field("port","Локальный порт",cfg.Port.ToString(),false);field("python","Python (если нет в выпуске)",cfg.Python,true);field("key","Файл ключа (необязательно)",cfg.ProviderKeyFile,true);
        var backend=new ComboBox{DropDownStyle=ComboBoxStyle.DropDownList,Dock=DockStyle.Fill};backend.Items.AddRange(new object[]{"disabled","docker"});backend.SelectedItem=cfg.Backend=="docker"?"docker":"disabled";fields.Controls.Add(new Label{Text="Запуск кода",AutoSize=true},0,row);fields.Controls.Add(backend,1,row++);
        var browser=new CheckBox{Text="Изолированный браузер сайтов",Checked=cfg.Browser,AutoSize=true};fields.Controls.Add(browser,1,row++);
        var note=new Label{Text="Candy от MintCandy автоматически выберет папки, свободный порт и доступную модель. Нажмите «Установить и запустить». Свои параметры доступны в разделе «Дополнительно».",Dock=DockStyle.Top,Height=55,Padding=new Padding(16,0,16,0)};
        var log=new TextBox{Multiline=true,ReadOnly=true,ScrollBars=ScrollBars.Vertical,Dock=DockStyle.Fill,Font=new Font("Consolas",9)};
        var actions=new FlowLayoutPanel{Dock=DockStyle.Bottom,Height=92,Padding=new Padding(12),AutoScroll=true};
        Func<LauncherConfig> read=()=>{int port;if(!Int32.TryParse(inputs["port"].Text,out port))throw new ArgumentException("Неверный порт");return new LauncherConfig{InstallDir=inputs["install"].Text.Trim(),DataDir=inputs["data"].Text.Trim(),Workspace=inputs["workspace"].Text.Trim(),Provider=inputs["provider"].Text.Trim(),Model=inputs["model"].Text.Trim(),Label=inputs["label"].Text.Trim(),Project=inputs["project"].Text.Trim(),Port=port,Python=inputs["python"].Text.Trim(),ProviderKeyFile=inputs["key"].Text.Trim(),Backend=(string)backend.SelectedItem,Browser=browser.Checked,AutoUpdates=cfg.AutoUpdates,ManagedModel=cfg.ManagedModel&&inputs["provider"].Text.Trim()==cfg.Provider&&inputs["model"].Text.Trim()==cfg.Model,ManagedModelPath=cfg.ManagedModelPath,ManagedRuntimeArchive=cfg.ManagedRuntimeArchive,ProviderLoopback=cfg.ProviderLoopback};};
        Action<LauncherConfig> fill=c=>{inputs["install"].Text=c.InstallDir;inputs["data"].Text=c.DataDir;inputs["workspace"].Text=c.Workspace;inputs["provider"].Text=c.Provider;inputs["model"].Text=c.Model;inputs["label"].Text=c.Label;inputs["project"].Text=c.Project;inputs["port"].Text=c.Port.ToString();inputs["python"].Text=c.Python;inputs["key"].Text=c.ProviderKeyFile;backend.SelectedItem=c.Backend;browser.Checked=c.Browser;};
        Action<string,string[]> add=(label,modes)=>{var b=new Button{Text=label,AutoSize=true,Height=30,Visible=label=="Установить и запустить"};b.Click+=async(s,e)=>{actions.Enabled=false;fields.Enabled=false;try{var c=read();if(!advanced&&!testUI&&!File.Exists(Path.Combine(c.InstallDir,"current.json"))){log.AppendText("Определяю настройки и доступную модель..."+Environment.NewLine);string discoveryPython=FindPython(c,BundleRoot);var discovery=await Task.Run(()=>Discover(c,BundleRoot,discoveryPython));c=discovery.Config;fill(c);if(discovery.State=="docker-required"){log.AppendText("Подготавливаю Docker. Если появится окно установщика, завершите установку в нём."+Environment.NewLine);string dockerSetup=await Task.Run(()=>Capture(discoveryPython,new[]{"-I",Path.Combine(BundleRoot,"bootstrap.py"),"--mode","ensure-docker"},1800000));log.AppendText(dockerSetup+Environment.NewLine);discovery=await Task.Run(()=>Discover(c,BundleRoot,discoveryPython));c=discovery.Config;fill(c);if(discovery.State=="docker-required")throw new Exception("Завершите установку Docker Desktop и запустите приложение повторно.");}if(discovery.State=="model-selection-required"){log.AppendText("Загружаю и проверяю компактную локальную модель..."+Environment.NewLine);string prepared=await Task.Run(()=>Capture(discoveryPython,new[]{"-I",Path.Combine(BundleRoot,"bootstrap.py"),"--mode","ensure-model","--cache-dir",Path.Combine(c.DataDir,"models")},3600000));var ready=Json.Deserialize<Dictionary<string,object>>(prepared);object provider;if(!ready.TryGetValue("provider",out provider)||!(provider is Dictionary<string,object>))throw new Exception("Модель ещё не готова. Завершите установку модели и повторите запуск.");var model=(Dictionary<string,object>)provider;c.Provider=(string)model["baseUrl"];c.Model=(string)model["modelId"];c.ManagedModel=true;c.ManagedModelPath=(string)model["modelPath"];c.ManagedRuntimeArchive=(string)model["runtimeArchive"];c.ProviderLoopback=false;fill(c);}}Validate(c);if(testUI){log.AppendText("Тестовый режим: настройки проверены, программы и контейнеры не запускались."+Environment.NewLine);return;}string app=ApplicationRoot(c),python=FindPython(c,app);string[] operations=(!advanced&&modes.Length>1&&File.Exists(Path.Combine(c.InstallDir,"current.json")))?new[]{"start"}:modes;foreach(string mode in operations){log.AppendText(mode+"..."+Environment.NewLine);string output=await Task.Run(()=>Capture(python,DeployArgs(c,app,mode),mode=="build"?1800000:180000));log.AppendText(output+Environment.NewLine);if(mode=="check"){var checkedResult=Json.Deserialize<Dictionary<string,object>>(output);object ready;if(checkedResult.TryGetValue("prerequisites_ready",out ready)&&ready is bool&&!(bool)ready){log.AppendText("Docker/Compose ещё не готовы. Установите и откройте Docker Desktop перед запуском."+Environment.NewLine);if(modes.Length>1)throw new Exception("Сначала завершите подготовку Docker Desktop.");}}}Save(c);cfg=c;if(Array.IndexOf(operations,"prepare")>=0)SaveUpdatePolicy(c);StartWatcher(c);if(Array.IndexOf(modes,"start")>=0)Process.Start(new ProcessStartInfo("http://127.0.0.1:"+c.Port+"/"){UseShellExecute=true});}catch(Exception ex){log.AppendText("Ошибка: "+ex.Message+Environment.NewLine);}finally{actions.Enabled=true;fields.Enabled=true;}};actions.Controls.Add(b);};
        add("Проверить",new[]{"check"});add("Установить и запустить",new[]{"check","prepare","build","start"});add("Запустить",new[]{"start"});add("Остановить",new[]{"stop"});add("Статус",new[]{"status"});add("Применить настройки",new[]{"check","prepare"});
        var updates=new CheckBox{Text="Обновления при запуске и каждые 6 часов (в этом сеансе Windows)",Checked=cfg.AutoUpdates,AutoSize=true};
        updates.CheckedChanged+=(s,e)=>{cfg.AutoUpdates=updates.Checked;if(testUI)return;try{Save(cfg);SaveUpdatePolicy(cfg);if(cfg.AutoUpdates)StartWatcher(cfg);}catch(Exception ex){log.AppendText("Настройка обновлений не сохранена: "+ex.Message+Environment.NewLine);}};fields.Controls.Add(updates,1,row++);
        var updateButton=new Button{Text="Проверить обновления",AutoSize=true,Height=30,Visible=false};updateButton.Click+=async(s,e)=>{actions.Enabled=false;try{var c=read();if(!advanced&&!testUI&&!File.Exists(Path.Combine(c.InstallDir,"current.json"))){log.AppendText("Определяю настройки и доступную модель..."+Environment.NewLine);string discoveryPython=FindPython(c,BundleRoot);var discovery=await Task.Run(()=>Discover(c,BundleRoot,discoveryPython));c=discovery.Config;fill(c);if(discovery.State=="docker-required"){log.AppendText("Подготавливаю Docker. Если появится окно установщика, завершите установку в нём."+Environment.NewLine);string dockerSetup=await Task.Run(()=>Capture(discoveryPython,new[]{"-I",Path.Combine(BundleRoot,"bootstrap.py"),"--mode","ensure-docker"},1800000));log.AppendText(dockerSetup+Environment.NewLine);discovery=await Task.Run(()=>Discover(c,BundleRoot,discoveryPython));c=discovery.Config;fill(c);if(discovery.State=="docker-required")throw new Exception("Завершите установку Docker Desktop и запустите приложение повторно.");}if(discovery.State=="model-selection-required"){log.AppendText("Загружаю и проверяю компактную локальную модель..."+Environment.NewLine);string prepared=await Task.Run(()=>Capture(discoveryPython,new[]{"-I",Path.Combine(BundleRoot,"bootstrap.py"),"--mode","ensure-model","--cache-dir",Path.Combine(c.DataDir,"models")},3600000));var ready=Json.Deserialize<Dictionary<string,object>>(prepared);object provider;if(!ready.TryGetValue("provider",out provider)||!(provider is Dictionary<string,object>))throw new Exception("Модель ещё не готова. Завершите установку модели и повторите запуск.");var model=(Dictionary<string,object>)provider;c.Provider=(string)model["baseUrl"];c.Model=(string)model["modelId"];c.ManagedModel=true;c.ManagedModelPath=(string)model["modelPath"];c.ManagedRuntimeArchive=(string)model["runtimeArchive"];c.ProviderLoopback=false;fill(c);}}Validate(c);if(testUI){log.AppendText("Тестовый режим: обновления не загружались."+Environment.NewLine);return;}string app=ApplicationRoot(c),python=FindPython(c,app);log.AppendText(await Task.Run(()=>Update(c,app,python))+Environment.NewLine);}catch(Exception ex){log.AppendText("Обновление не применено: "+ex.Message+Environment.NewLine);}finally{actions.Enabled=true;}};actions.Controls.Add(updateButton);
        form.Shown+=async(s,e)=>{if(testUI||!cfg.AutoUpdates||!File.Exists(Path.Combine(cfg.InstallDir,"current.json")))return;actions.Enabled=false;try{Validate(cfg);string app=ApplicationRoot(cfg),python=FindPython(cfg,app);log.AppendText(await Task.Run(()=>Update(cfg,app,python))+Environment.NewLine);StartWatcher(cfg);}catch(Exception ex){log.AppendText("Обновление не применено; текущая версия сохранена: "+ex.Message+Environment.NewLine);}finally{actions.Enabled=true;}};
        var advancedButton=new Button{Text="Дополнительно",AutoSize=true,Height=30};advancedButton.Click+=(s,e)=>{advanced=!advanced;fields.Visible=advanced;foreach(Control item in actions.Controls)if(item!=advancedButton)item.Visible=advanced||item.Text=="Установить и запустить";form.ClientSize=advanced?new Size(850,850):new Size(720,440);advancedButton.Text=advanced?"Скрыть параметры":"Дополнительно";};actions.Controls.Add(advancedButton);
        if(testUI)form.Text+=" - TEST (без запуска служб)";
        form.Controls.Add(log);form.Controls.Add(actions);form.Controls.Add(note);form.Controls.Add(fields);Application.Run(form);return 0;
    }
}
